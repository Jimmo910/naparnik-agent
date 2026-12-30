//! The Linux backend: bubblewrap (`bwrap`).
//!
//! The command runs in new mount, PID, IPC (and, without `network`, network) namespaces:
//! - `--unshare-ipc`: its own System V shared memory, semaphores and message queues, and its own
//!   POSIX message queues (POSIX shared memory is a file in `/dev/shm`, which `--dev` makes fresh);
//! - `--symlink`, `--dir` and `--ro-bind <place> <place>`: an empty root with the places of the host
//!   a command needs, read-only ([`view`]), and `--remount-ro /` after everything else, so that the
//!   root itself cannot be written; with `[sandbox] readable = ["/"]` it is `--ro-bind / /`, the
//!   whole file system. A path outside the view gets no mount below: it is not there;
//! - `--dev /dev`, `--proc /proc`: fresh ones,
//!   mounted after the read-write binds below so that none can cover them (a write root of `/`
//!   is refused anyway: [`SandboxPolicy::refuse_root_write_root`]);
//! - `--bind <session dir>/tmp /tmp`, `--bind <session dir>/var-tmp /var/tmp`: the session's own
//!   temp directories instead of the host's, where the sockets of the user's tmux, screen and
//!   editors live ([`private_tmp`]); the session's directory is made in the program's data
//!   directory, outside every write root;
//! - `--bind <root> <root>` for each existing write root, and `--bind <dir> <dir>` for each
//!   directory between a write root and a protected path below ([`guards`]: a mount point
//!   cannot be renamed, so no command can carry a protected path away from where the next
//!   command protects it); parents first;
//! - `--ro-bind <path> <path>` for each existing write-deny path (`.naparnik/` inside the
//!   project) and each existing `.git` (directory or `gitdir:` file) found under the policy's
//!   git roots (the walk is cached with the secrets scan: [`SecretsCache`]): the whole git
//!   directory read-only, and a mount point, so it cannot be renamed or removed either
//!   ([`super::git`] says why not only its dangerous entries); a missing `.git` gets no mount
//!   (it would stay behind in the user's directory as an empty mount point), so a command may
//!   create one (the known gap below);
//! - `--ro-bind <path> <path>` for each existing home write-deny path inside a write root
//!   ([`SandboxPolicy::home_write_deny`]: shell profiles, autostart, `~/.gitconfig`, `~/bin`, ...
//!   when the project root is at or above the home directory); an entry that does not exist yet
//!   (say `~/.bash_profile`) cannot be protected without creating it, so a command may create it
//!   (the known gap below);
//! - `--ro-bind /dev/null <file>` over each existing secret file (the policy's `read_deny` and
//!   [`SandboxPolicy::project_secrets`], canonical: a secret reached through a project symlink is
//!   hidden at its target); bind mounts are `nodev`, so opening it fails with "Permission denied".
//!   [`SecretsCache`] caches the search in the project, visible parts of added directories
//!   and `[sandbox] readable`;
//! - `--tmpfs <dir> --remount-ro <dir>`: an empty read-only directory over each secret directory;
//! - `--unshare-net` unless the network is allowed (only a down loopback is left); then also the
//!   file-system Unix sockets of services outside the sandbox are masked ([`SOCKET_MASKS`]: the
//!   per-user runtime directories with the session bus, ssh/gpg agents and `systemd --user`, the
//!   X11 sockets, docker, containerd, the system bus): an existing directory gets the empty
//!   tmpfs, an existing socket `/dev/null` (connecting fails). A mask that holds a write root
//!   (`TMPDIR` under `/run/user/<uid>`) is applied around it ([`masks`]). The sockets found in the
//!   write roots are masked too ([`masks::in_write_roots`]). Abstract Unix sockets belong to the
//!   network namespace, so they are out of reach too;
//! - `--seccomp 3` unless the network is allowed: a command cannot make a Unix socket at all, so no
//!   socket file is reachable, masked or not, nor a socket of the families that ignore the network
//!   namespace ([`seccomp`]: `/bin/sh` opens the filter for `bwrap`);
//! - where the kernel has Landlock, the command is started through our own program, which first
//!   forbids itself every write outside the write roots ([`landlock`]: named pipes too);
//! - `bwrap` and the programs before and after it start without the variables of the dynamic
//!   loader (`LD_*` and the like); the command gets them ([`super::loader_env`]);
//! - `--unshare-pid` + `--die-with-parent`: when `bwrap` is killed (timeout, cancel: the process
//!   group of `process`), its PID 1 dies and the kernel kills every process of the sandbox, also
//!   those `--new-session` (against `TIOCSTI` on the terminal) moved out of the group.
//!
//! Flags as in `bwrap --help` of bubblewrap 0.8.0 and the bwrap(1) manual
//! (<https://github.com/containers/bubblewrap/blob/v0.8.0/bwrap.xml>): mount operations are
//! applied in the order given, each on top of the earlier ones; a destination that does not exist
//! is created, which is why only existing paths are mounted (in a read-only parent that fails, in
//! the writable project it would leave an empty file or directory behind). Arguments go to
//! `bwrap` as they are (no shell, no escaping): any path that is valid UTF-8, absolute and without
//! `..` is passed exactly; others are refused ([`SandboxError::UnsafePath`]).
//!
//! After each command the repository watch ([`repo_watch`]) looks for git repositories under the
//! git roots that the command created or changed and whose settings run programs.
//!
//! Known gaps: a write-deny path that does not exist yet (usually `.naparnik/`, or a missing shell
//! profile when the project root is the home directory) cannot be protected without creating it
//! in the user's directory, so a sandboxed command may create it (trust is pinned to the content
//! and source of the settings file instead); a new `.git` can be created where there was none (the
//! project root included; see [`super::git`]): it is found after the command, not prevented.

mod args;
mod guards;
pub mod landlock;
pub mod masks;
pub mod mountinfo;
mod private_tmp;
pub mod repo_watch;
pub mod seccomp;
mod settled;
pub mod view;

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

pub use args::bwrap_args;
use args::path_arg;
pub use guards::{
    Baseline, MAX_MOUNTS, refuse_protected_symlinks, rename_guards, symlink_on_the_way,
};
pub use private_tmp::{PRIVATE_DIRS, PrivateTmp, TmpProblem};
pub use repo_watch::{RepoEvent, RepoWatch};
use settled::settled;
use view::View;

use super::{
    Availability, ProbeRunner, ProjectScan, SandboxBackend, SandboxError, SandboxNotice,
    SandboxPolicy, ScanLimits, SecretsCache, loader_env, probe_failure,
};
use crate::text;

/// The backend's name ([`SandboxBackend::name`]); the denial hint for a .git write keys on it.
pub const NAME: &str = "bwrap";

/// Where `bwrap` is looked for first, in this order; then `PATH`.
pub const SYSTEM_BWRAP: &[&str] = &["/usr/bin/bwrap", "/bin/bwrap", "/usr/local/bin/bwrap"];

/// Unix sockets (and directories of them) of services outside the sandbox, masked when the
/// network is denied (when they exist). Every other socket file under `/run` is masked as well
/// ([`masks::sockets_in`]).
pub const SOCKET_MASKS: &[&str] = &[
    "/run/user",
    "/tmp/.X11-unix",
    "/var/run/docker.sock",
    "/run/docker.sock",
    "/run/dbus/system_bus_socket",
    "/var/run/dbus/system_bus_socket",
    "/run/containerd",
    // Docker's own runtime directory: sockets of its networks come and go with the containers.
    "/run/docker",
    "/run/screen",
    "/var/run/screen",
    // LXD keeps its socket outside `/run`; its group is as good as root.
    "/var/lib/lxd/unix.socket",
    "/var/snap/lxd/common/lxd/unix.socket",
];

/// How much of the probe's error output goes into the reason.
const PROBE_REASON_CHARS: usize = 300;

/// A start of the probe that failed.
struct NotStarted {
    why: String,
    /// It did not end in time.
    timed_out: bool,
}

/// The bubblewrap backend.
#[derive(Debug, Clone)]
pub struct BwrapBackend {
    /// The `bwrap` program (absolute); `None`: not found.
    program: Option<PathBuf>,
    /// What to mask when the network is denied ([`SOCKET_MASKS`]; other paths in tests).
    socket_masks: Vec<PathBuf>,
    /// Where every socket file is masked too when the network is denied, looked for before each
    /// command ([`masks::RUNTIME_SOCKET_DIRS`]; a directory of the test in tests).
    runtime_dirs: Vec<PathBuf>,
    /// The secrets scan of the project, cached for the session.
    secrets: Arc<SecretsCache>,
    /// The protected paths that existed when the session started.
    baseline: Arc<Baseline>,
    /// The session's own `/tmp` and `/var/tmp`.
    private_tmp: Arc<PrivateTmp>,
    /// Repositories a command creates or changes ([`repo_watch`]).
    repos: Arc<RepoWatch>,
    /// The processor the socket filter is for ([`seccomp`]).
    arch: &'static str,
    /// Why every command is refused though `bwrap` works: it does not start with the socket filter
    /// or with the narrow view (found by [`SandboxBackend::probe_policy`]).
    refuses: Arc<Mutex<Option<SandboxError>>>,
    /// The directories of `PATH`, which commands see ([`view`]).
    path_dirs: Vec<PathBuf>,
    /// The second layer ([`landlock`]).
    landlock: Arc<landlock::Layer>,
    /// Variables of this process for the commands alone ([`loader_env`]).
    loader_vars: Vec<(String, OsString)>,
}

/// The policy resolved against the file system at spawn time: what [`bwrap_args`] mounts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BwrapMounts {
    /// Existing directories bound read-write.
    pub write_roots: Vec<PathBuf>,
    /// Directories between a write root and a protected path, bound onto themselves read-write
    /// so that they cannot be renamed ([`rename_guards`]).
    pub guards: Vec<PathBuf>,
    /// Existing paths inside them bound read-only again (write-deny paths, `.git` entries).
    pub read_only: Vec<PathBuf>,
    /// Existing secret files: `/dev/null` over each.
    pub hidden_files: Vec<PathBuf>,
    /// Existing secret directories: an empty read-only tmpfs over each.
    pub hidden_dirs: Vec<PathBuf>,
    /// The session's own temp directories: (directory of the session, where it is mounted).
    pub private_tmp: Vec<(PathBuf, PathBuf)>,
    /// What is there of the host besides.
    pub view: View,
    /// Keep the network namespace.
    pub network: bool,
}

impl BwrapBackend {
    /// `bwrap` from the [`SYSTEM_BWRAP`] locations, then from `path` (the value of `PATH`);
    /// never one inside `untrusted` (the project root, the write roots, the temp directory: a
    /// sandboxed command could have planted it there).
    pub fn find(path: Option<&OsStr>, untrusted: &[PathBuf]) -> Self {
        let system: Vec<PathBuf> = SYSTEM_BWRAP.iter().map(PathBuf::from).collect();
        Self::find_in(&system, path, untrusted)
    }

    /// [`BwrapBackend::find`] with other fixed locations (tests). Each candidate is an absolute
    /// file, taken canonical; one whose canonical path is inside (or is) an `untrusted` path
    /// is skipped.
    pub fn find_in(system: &[PathBuf], path: Option<&OsStr>, untrusted: &[PathBuf]) -> Self {
        let path_dirs: Vec<PathBuf> = path
            .map(|paths| std::env::split_paths(paths).collect())
            .unwrap_or_default();
        let in_path = path_dirs.iter().map(|dir| dir.join("bwrap"));
        let program = system
            .iter()
            .cloned()
            .chain(in_path)
            .filter(|p| p.is_absolute() && p.is_file())
            .filter_map(|p| fs::canonicalize(p).ok())
            .find(|p| !untrusted.iter().any(|dir| p.starts_with(dir)));
        Self {
            path_dirs,
            ..Self::with_program(program)
        }
    }

    /// This `bwrap` program (`None`: the backend is unavailable), masking [`SOCKET_MASKS`], the
    /// session's temp directories made in the policy's data directory ([`PrivateTmp`]).
    pub fn with_program(program: Option<PathBuf>) -> Self {
        Self {
            program,
            socket_masks: SOCKET_MASKS.iter().map(PathBuf::from).collect(),
            runtime_dirs: masks::RUNTIME_SOCKET_DIRS
                .iter()
                .map(PathBuf::from)
                .collect(),
            secrets: Arc::default(),
            baseline: Arc::default(),
            private_tmp: Arc::new(PrivateTmp::new()),
            repos: Arc::default(),
            arch: std::env::consts::ARCH,
            refuses: Arc::default(),
            path_dirs: Vec::new(),
            landlock: Arc::default(),
            loader_vars: Vec::new(),
        }
    }

    /// The same backend giving commands the variables `vars` of the dynamic loader, which its own
    /// programs start without ([`loader_env`]).
    #[must_use]
    pub fn with_loader_vars(mut self, vars: Vec<(String, OsString)>) -> Self {
        self.loader_vars = loader_env::carried(vars);
        self
    }

    /// The same backend with the Landlock layer, applied by our own program `program`.
    #[must_use]
    pub fn with_landlock(mut self, program: Option<PathBuf>) -> Self {
        self.landlock = Arc::new(landlock::Layer::new(program));
        self
    }

    /// The same backend on another processor (tests).
    #[must_use]
    pub fn with_arch(mut self, arch: &'static str) -> Self {
        self.arch = arch;
        self
    }

    /// The same backend making the session's temp directories in `base` (tests).
    #[must_use]
    pub fn with_tmp_base(mut self, base: PathBuf) -> Self {
        self.private_tmp = Arc::new(PrivateTmp::in_base(base));
        self
    }

    /// The session's temp directory, once a command has made it (tests).
    pub fn private_tmp_dir(&self) -> Option<PathBuf> {
        self.private_tmp.path()
    }

    /// The same backend keeping its secrets scan in `cache` (tests count the scans).
    #[must_use]
    pub fn with_secrets_cache(mut self, cache: Arc<SecretsCache>) -> Self {
        self.secrets = cache;
        self
    }

    /// The same backend masking `more` too (the sockets named by this process's environment:
    /// [`masks::from_env`]).
    #[must_use]
    pub fn with_more_socket_masks(mut self, more: Vec<PathBuf>) -> Self {
        self.socket_masks.extend(more);
        self
    }

    /// The same backend masking `masks` instead of [`SOCKET_MASKS`] and of the sockets under
    /// [`masks::RUNTIME_SOCKET_DIRS`] (tests: sockets the test created in its own directory; the
    /// walk of the host's `/run` would find the sockets other tests make and remove meanwhile).
    #[must_use]
    pub fn with_socket_masks(mut self, masks: Vec<PathBuf>) -> Self {
        self.socket_masks = masks;
        self.runtime_dirs = Vec::new();
        self
    }

    /// The same backend looking for sockets to mask in `dirs` instead of
    /// [`masks::RUNTIME_SOCKET_DIRS`] (tests: a directory with the test's own listener).
    #[must_use]
    pub fn with_runtime_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.runtime_dirs = dirs;
        self
    }

    pub fn program(&self) -> Option<&Path> {
        self.program.as_deref()
    }

    /// `Err` when commands of `policy` need a socket filter and this processor has none.
    fn has_filter(&self, policy: &SandboxPolicy) -> Result<(), SandboxError> {
        if policy.network {
            return Ok(());
        }
        seccomp::supported(self.arch)
    }

    /// What a command that starts `program` sees of the host now, before [`view::narrow`].
    fn view_for(&self, policy: &SandboxPolicy, program: Option<&Path>) -> View {
        view::resolve(policy, &self.path_dirs, self.landlock.program(), program)
    }

    /// The mounts of a probe: the view alone, without write roots.
    fn probe_mounts(&self, policy: &SandboxPolicy) -> BwrapMounts {
        let mut mounts = BwrapMounts::default();
        view::narrow(&mut mounts, self.view_for(policy, None));
        mounts
    }

    /// Runs `true` in the namespaces of a command without the network with `mounts`, with the
    /// socket filter in `filter` when given; `Err`: why it does not start.
    fn start(
        &self,
        program: &Path,
        mounts: &BwrapMounts,
        filter: Option<&Path>,
        runner: &dyn ProbeRunner,
    ) -> Result<(), NotStarted> {
        let args = bwrap_args(program, mounts, &["true".to_owned()]);
        let args = match filter {
            Some(file) => args.and_then(|args| seccomp::with_filter(args, file)),
            None => args,
        };
        let args = args.map_err(|e| NotStarted {
            why: e.to_string(),
            timed_out: false,
        })?;
        let one_line = |stderr: &str| stderr.split_whitespace().collect::<Vec<_>>().join(" ");
        let output = runner.run(&args);
        let is_late = |e: &io::Error| e.kind() == io::ErrorKind::TimedOut;
        let timed_out = output.as_ref().is_err_and(is_late);
        probe_failure(output, one_line, PROBE_REASON_CHARS)
            .map_err(|why| NotStarted { why, timed_out })
    }

    /// One start as commands get it: in the narrow view and, without the network, with the socket
    /// filter. When that fails, [`Self::why_not`] tells the reasons apart. When no file for the
    /// filter can be made, only the start without it is tried. A start that did not end in time
    /// refuses the commands ([`hung`]).
    fn probe_start(&self, policy: &SandboxPolicy, runner: &dyn ProbeRunner) -> Availability {
        let Some(program) = &self.program else {
            return self.probe(runner);
        };
        let filter = if policy.network {
            None
        } else {
            seccomp::probe_file(&policy.data_dir, self.arch)
        };
        let filter = filter.as_ref().map(|file| file.path());
        let mounts = self.probe_mounts(policy);
        let (availability, refuses) = match self.start(program, &mounts, filter, runner) {
            Ok(()) => (Availability::Available, None),
            Err(failed) if failed.timed_out => {
                (Availability::Available, Some(hung(&mounts, failed.why)))
            }
            Err(failed) => self.why_not(program, &mounts, filter.is_some(), failed.why, runner),
        };
        *self.refuses.lock().unwrap_or_else(PoisonError::into_inner) = refuses;
        availability
    }

    /// One start with the whole file system and without the filter: whether `bwrap` works at all.
    fn start_whole(&self, program: &Path, runner: &dyn ProbeRunner) -> Result<(), NotStarted> {
        let whole = BwrapMounts {
            view: View::whole(),
            ..BwrapMounts::default()
        };
        self.start(program, &whole, None, runner)
    }

    /// Why the start with `mounts` (and the filter when `filtered`) failed with `why`: `bwrap` does
    /// not work here at all (unavailable: it fails at once with the whole file system too), or it
    /// does not end even so, or only the filter does not work (a kernel without seccomp filters),
    /// or only the narrow view. All but the first are not "unavailable": in mode `auto` commands
    /// would then run without isolation. It stays available and [`SandboxBackend::preflight`]
    /// refuses every command.
    fn why_not(
        &self,
        program: &Path,
        mounts: &BwrapMounts,
        filtered: bool,
        why: String,
        runner: &dyn ProbeRunner,
    ) -> (Availability, Option<SandboxError>) {
        match self.start_whole(program, runner) {
            Ok(()) => {}
            Err(failed) if failed.timed_out => {
                let refuses = SandboxError::StartHangs(failed.why);
                return (Availability::Available, Some(refuses));
            }
            Err(failed) => return (does_not_start(&failed.why), None),
        }
        let narrow = if filtered {
            let started = self.start(program, mounts, None, runner);
            started.map_err(|failed| failed.why)
        } else {
            Err(why.clone())
        };
        let refuses = match narrow {
            Ok(()) => SandboxError::SocketFilterFails(why),
            Err(why) => SandboxError::ViewFails(why),
        };
        (Availability::Available, Some(refuses))
    }

    /// What to mount for one command that starts `program` now ([`mounts_for_scan`] in the narrow
    /// view), the sockets looked for afresh.
    fn mounts_now(
        &self,
        policy: &SandboxPolicy,
        session: &Path,
        program: Option<&Path>,
    ) -> Result<BwrapMounts, SandboxError> {
        let (view, scan) = self.scanned_view(policy, program)?;
        let mut socket_masks = self.socket_masks.clone();
        if !policy.network {
            let found = masks::sockets_in(&self.runtime_dirs, &self.socket_masks);
            socket_masks.extend(found);
            socket_masks.extend(masks::in_write_roots(policy, &scan, &self.socket_masks));
        }
        let mut mounts = mounts_for_scan(policy, &scan, &socket_masks, Some(session));
        view::narrow(&mut mounts, view);
        Ok(mounts)
    }
}

/// The refusal for a start in `mounts` that did not end in time. No other program is started after
/// it, so nobody knows whether `bwrap` works, and "unavailable" would mean no isolation in mode
/// `auto`.
fn hung(mounts: &BwrapMounts, why: String) -> SandboxError {
    if mounts.view.is_whole() {
        SandboxError::StartHangs(why)
    } else {
        SandboxError::ViewFails(why)
    }
}

/// `bwrap` does not work here: `why` it did not start.
fn does_not_start(why: &str) -> Availability {
    Availability::Unavailable(format!("{}: {why}", text::BWRAP_PROBE_FAILED))
}

impl SandboxBackend for BwrapBackend {
    fn name(&self) -> &'static str {
        NAME
    }

    /// Runs `true` as [`Self::start`] does, without the socket filter and with the whole file
    /// system: whether `bwrap` works at all.
    fn probe(&self, runner: &dyn ProbeRunner) -> Availability {
        let Some(program) = &self.program else {
            return Availability::Unavailable(text::BWRAP_NOT_FOUND.to_owned());
        };
        match self.start_whole(program, runner) {
            Ok(()) => Availability::Available,
            Err(failed) => does_not_start(&failed.why),
        }
    }

    /// Records the protected paths that exist now ([`Baseline`]), then [`Self::probe_start`] and,
    /// when commands can run, the one of the second layer ([`landlock::Layer::probe`]).
    fn probe_policy(&self, policy: &SandboxPolicy, runner: &dyn ProbeRunner) -> Availability {
        self.baseline.record(policy);
        let availability = self.probe_start(policy, runner);
        let refuses = self.refuses.lock().unwrap_or_else(PoisonError::into_inner);
        let runs = refuses.is_none() && self.has_filter(policy).is_ok();
        drop(refuses);
        if let (Availability::Available, true, Some(bwrap)) = (&availability, runs, &self.program) {
            let mounts = self.probe_mounts(policy);
            let wrapped = |argv: &[String]| bwrap_args(bwrap, &mounts, argv);
            self.landlock
                .probe(policy, self.other_view(), wrapped, runner);
        }
        availability
    }

    /// Whether the second layer works here.
    fn detail(&self) -> Option<String> {
        self.landlock.status().map(|status| status.line())
    }

    /// The second layer that is off because its probe did not end: it may work next time.
    fn start_warning(&self) -> Option<String> {
        let status = self.landlock.status()?;
        matches!(status, landlock::Status::TimedOut(_)).then(|| status.line())
    }

    fn wrap(&self, policy: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError> {
        let Some(program) = &self.program else {
            return Err(SandboxError::Unavailable(text::BWRAP_NOT_FOUND.to_owned()));
        };
        self.preflight(policy)?;
        self.baseline.check(policy)?;
        let session = self.private_tmp.dir(&policy.data_dir)?;
        let started = argv.first().map(Path::new);
        let mounts = settled(|| self.mounts_now(policy, &session, started))?;
        guards::within_limit(&mounts, MAX_MOUNTS)?;
        let argv = loader_env::restore(&self.loader_vars, policy, argv);
        let args = bwrap_args(program, &mounts, &self.landlock.command(&mounts, &argv))?;
        if policy.network {
            return Ok(args);
        }
        seccomp::with_filter(args, &seccomp::file_in(&session, self.arch)?)
    }

    /// Those of the dynamic loader: `/bin/sh`, `bwrap` and our own program start before the sandbox
    /// is complete.
    fn keeps_from_launcher(&self, name: &str) -> bool {
        loader_env::is_loader_env(name)
    }

    fn launcher_env(&self, policy: &SandboxPolicy) -> Vec<(String, OsString)> {
        loader_env::launcher_env(&self.loader_vars, policy)
    }

    /// [`preflight`], without the network a socket filter for this processor ([`seccomp`]), and what
    /// the probe found.
    fn preflight(&self, policy: &SandboxPolicy) -> Result<(), SandboxError> {
        preflight(policy)?;
        self.has_filter(policy)?;
        let refuses = self.refuses.lock().unwrap_or_else(PoisonError::into_inner);
        refuses.clone().map_or(Ok(()), Err)
    }

    /// The view and the write roots; the fresh directories are in [`Self::other_view`].
    fn view(&self, policy: &SandboxPolicy) -> Option<Vec<PathBuf>> {
        let mut mounts = mounts_for_scan(policy, &ProjectScan::default(), &[], None);
        view::narrow(&mut mounts, self.view_for(policy, None));
        let mut places = mounts.view.shown;
        places.extend(mounts.write_roots);
        Some(places)
    }

    fn view_warnings(&self, policy: &SandboxPolicy) -> Vec<String> {
        view::warnings(policy, &self.view_for(policy, None))
    }

    /// The session's own `/tmp` ([`private_tmp`]).
    fn session_dir(&self) -> Option<PathBuf> {
        private_tmp::seen_at()
    }

    /// Removes the session's temp directory ([`PrivateTmp::remove`]).
    fn close(&self) {
        self.private_tmp.remove();
    }

    fn files_changed(&self) {
        self.secrets.invalidate();
    }

    fn policy_changed(&self, policy: &SandboxPolicy) -> Result<(), SandboxError> {
        self.baseline.extend(policy);
        self.secrets.invalidate();
        self.repos.root_added(policy, ScanLimits::default());
        Ok(())
    }

    /// The snapshot of the repository watch ([`RepoWatch::command_starts`]) under the git roots.
    fn command_starts(&self, policy: &SandboxPolicy) {
        if !policy.git_roots.is_empty() {
            self.repos.command_starts(policy, ScanLimits::default());
        }
    }

    /// What the command did to repositories ([`RepoWatch::command_ended`]).
    fn command_ended(&self, policy: &SandboxPolicy) -> Option<SandboxNotice> {
        if policy.git_roots.is_empty() {
            return None;
        }
        repo_watch::notice(&self.repos.command_ended(policy, ScanLimits::default()))
    }

    fn background(&self, starts: bool) {
        self.repos.background(starts);
    }

    fn denial_markers(&self) -> &'static [&'static str] {
        // bwrap's own setup errors ("bwrap: Can't mount ...").
        &["bwrap: "]
    }

    /// Fresh `/dev` and `/proc` (the program's own environment is there), the session's own
    /// temp directories, the masks in `/run`.
    fn other_view(&self) -> &'static [&'static str] {
        &["/dev", "/proc", "/run", "/tmp", "/var/tmp"]
    }
}

fn push_unique(list: &mut Vec<PathBuf>, path: PathBuf) {
    if !list.contains(&path) {
        list.push(path);
    }
}

/// What to mount for `policy` now: the existing write roots, write-deny paths and secrets, each
/// canonical (a secret path that is a symlink is hidden at its target), and without the network
/// the existing `socket_masks` (a directory as a hidden directory, anything else as a hidden
/// file; around a write root inside it: [`masks`]); no private temp directories. Past `limits`
/// of the project scan the command is refused, and so it is past [`MAX_MOUNTS`].
pub fn resolve_mounts(
    policy: &SandboxPolicy,
    limits: ScanLimits,
    socket_masks: &[PathBuf],
) -> Result<BwrapMounts, SandboxError> {
    preflight(policy)?;
    let search = view::searched(policy, None, socket_masks);
    let scan = ProjectScan::walk_in(policy, limits, &search)?;
    let mounts = mounts_for_scan(policy, &scan, socket_masks, None);
    guards::within_limit(&mounts, MAX_MOUNTS)?;
    Ok(mounts)
}

/// What refuses every command of `policy` whatever the files: a write root of `/`, a symlink
/// inside a write root on the way to a protected path ([`refuse_protected_symlinks`]).
pub fn preflight(policy: &SandboxPolicy) -> Result<(), SandboxError> {
    policy.refuse_root_write_root()?;
    refuse_protected_symlinks(policy)
}

/// [`resolve_mounts`] with the walks already made (`scan`: the project's secret paths and the
/// `.git` entries under the git roots, from [`ProjectScan::walk`] or the session's
/// [`SecretsCache`]), with the private `/tmp` and `/var/tmp` of the session's directory
/// `session` when given ([`private_tmp::apply`]); the rename guards last ([`rename_guards`]).
pub fn mounts_for_scan(
    policy: &SandboxPolicy,
    scan: &ProjectScan,
    socket_masks: &[PathBuf],
    session: Option<&Path>,
) -> BwrapMounts {
    let mut mounts = BwrapMounts {
        network: policy.network,
        ..BwrapMounts::default()
    };
    for root in &policy.write_roots {
        if let Ok(root) = fs::canonicalize(root)
            && root.is_dir()
        {
            push_unique(&mut mounts.write_roots, root);
        }
    }
    for path in &policy.write_deny {
        if !policy.is_linked_setting(path)
            && let Ok(path) = fs::canonicalize(path)
        {
            push_unique(&mut mounts.read_only, path);
        }
    }
    resolve_git(policy, &scan.git, &mut mounts);
    home_read_only(policy, &mut mounts);
    apply_read_denials(policy, scan, &mut mounts);
    if !policy.network {
        for mask in socket_masks {
            if let Ok(mask) = fs::canonicalize(mask) {
                masks::apply(&mut mounts, mask);
            }
        }
    }
    if let Some(session) = session {
        private_tmp::apply(&mut mounts, session);
    }
    mounts.guards = rename_guards(&mounts);
    mounts
}

fn apply_read_denials(policy: &SandboxPolicy, scan: &ProjectScan, mounts: &mut BwrapMounts) {
    for path in policy.read_deny.iter().chain(&scan.secrets) {
        let Ok(path) = fs::canonicalize(path) else {
            continue;
        };
        if path == policy.data_dir && policy.project_in_data_dir() {
            masks::apply(mounts, path);
        } else {
            hide(mounts, path);
        }
    }
}

/// The existing [`SandboxPolicy::home_write_deny`] paths, read-only (canonical: a dotfile that is
/// a symlink is protected at its target).
fn home_read_only(policy: &SandboxPolicy, mounts: &mut BwrapMounts) {
    for path in &policy.home_write_deny {
        if let Ok(path) = fs::canonicalize(path) {
            push_unique(&mut mounts.read_only, path);
        }
    }
}

/// The git rules ([`super::git`]): every existing `.git` under [`SandboxPolicy::git_roots`] and
/// the directories it leads to, also from [`SandboxPolicy::linked_git`] (`entries`, from
/// [`ProjectScan::git`]), are bound read-only as a whole where they lie in a write root. A missing
/// `.git` gets nothing (no mount point left in the user's directory).
fn resolve_git(policy: &SandboxPolicy, entries: &[PathBuf], mounts: &mut BwrapMounts) {
    if policy.git_roots.is_empty() {
        return;
    }
    let writable = |path: &Path| mounts.write_roots.iter().any(|root| path.starts_with(root));
    for entry in entries {
        if !writable(entry) {
            continue;
        }
        // A submodule's directory belongs to the enclosing repository.
        for parent in entry.ancestors().skip(1).take_while(|dir| writable(dir)) {
            if parent.ends_with(super::git::GIT_DIR) {
                push_unique(&mut mounts.read_only, parent.to_path_buf());
            }
        }
        push_unique(&mut mounts.read_only, entry.clone());
    }
}

/// `path` (existing, canonical) as a hidden directory or a hidden file.
fn hide(mounts: &mut BwrapMounts, path: PathBuf) {
    if path.is_dir() {
        push_unique(&mut mounts.hidden_dirs, path);
    } else {
        push_unique(&mut mounts.hidden_files, path);
    }
}

#[cfg(test)]
mod tests;
