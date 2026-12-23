//! Landlock, the second layer of the Linux sandbox. `bwrap` starts our own program with
//! [`CHILD_ARG`] instead of the command; that start forbids itself every write outside the write
//! roots and becomes the command (`naparnik_tools::command::landlock`, which makes the calls).
//!
//! What it stops that the read-only mounts and the socket filter do not:
//! - writing into a named pipe outside the write roots: a pipe on a read-only mount still opens
//!   for writing, and the program that reads it is outside the sandbox;
//! - with `network = true`, connecting to an abstract Unix socket of a program outside;
//! - changing mounts in a user namespace of the command's own (no Landlock domain with file rules
//!   may), so a mistake in the mounts or in the kernel's locks on them is not enough to write.
//!
//! What it cannot do: close a path inside an open one. `.git` and the secrets of a project stay
//! the work of the mounts.
//!
//! It only adds: a kernel without Landlock, or with its first version (which forbids every rename
//! between directories, so git and cargo would break), runs commands as before. The probe at the
//! start of the session decides ([`Layer::probe`]).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use super::BwrapMounts;
use crate::sandbox::{ProbeOutput, ProbeRunner, SandboxError, SandboxPolicy};

mod text;

/// The first argument of our program started to run one command. Not a command for people: started
/// by hand it only runs a program with fewer rights than it would have anyway.
pub const CHILD_ARG: &str = "__linux-sandbox-child";
/// After [`CHILD_ARG`]: only print what the kernel has ([`REPORT`]).
pub const PROBE_ARG: &str = "--probe";
/// After [`CHILD_ARG`]: the command may make Unix sockets (`network = true`).
pub const SOCKETS_ARG: &str = "--sockets";
/// Before the version in the answer to [`PROBE_ARG`], on stderr; version 0: no Landlock.
pub const REPORT: &str = "landlock version ";
/// The first version that allows renames between directories.
pub const MIN_VERSION: u32 = 2;

/// Whether commands get the layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Yes, with this version of the kernel's interface.
    Active(u32),
    /// The kernel has none, or it is switched off at boot.
    NoKernel,
    /// The kernel's version is below [`MIN_VERSION`].
    TooOld,
    /// Our own program cannot be started inside the sandbox.
    NoProgram,
    /// `bwrap` works, but the probe of the layer did not end in time; with what the runner said.
    TimedOut(String),
}

impl Status {
    /// The line for `naparnik doctor`.
    pub fn line(&self) -> String {
        match self {
            Self::Active(version) => text::landlock_active(*version),
            Self::NoKernel => text::LANDLOCK_NO_KERNEL.to_owned(),
            Self::TooOld => text::LANDLOCK_TOO_OLD.to_owned(),
            Self::NoProgram => text::LANDLOCK_NO_PROGRAM.to_owned(),
            Self::TimedOut(why) => text::landlock_timed_out(why),
        }
    }
}

/// Length and time of change: another build put in the program's place (an update) may not know
/// [`CHILD_ARG`].
type Build = (u64, Option<SystemTime>);

/// The layer of a session.
#[derive(Debug, Default)]
pub struct Layer {
    /// Our own program.
    program: Option<PathBuf>,
    /// The answer of the kernel and the build that gave it; `None`: not probed.
    probed: Mutex<Option<(Status, Option<Build>)>>,
}

impl Layer {
    pub fn new(program: Option<PathBuf>) -> Self {
        Self {
            program,
            probed: Mutex::new(None),
        }
    }

    /// Our own program, which commands must see.
    pub fn program(&self) -> Option<&Path> {
        self.program.as_deref()
    }

    /// Asks the kernel through `wrapped`, which puts the arguments of a program into the sandbox.
    /// The program must be visible to the commands of `policy`: not in a directory they see
    /// otherwise (`other_view`) or do not see at all.
    pub fn probe(
        &self,
        policy: &SandboxPolicy,
        other_view: &[&str],
        wrapped: impl Fn(&[String]) -> Result<Vec<String>, SandboxError>,
        runner: &dyn ProbeRunner,
    ) {
        let ask = |program: &Path| {
            let hidden = policy.read_deny.iter().any(|dir| program.starts_with(dir))
                || other_view.iter().any(|dir| program.starts_with(dir));
            if hidden {
                return None;
            }
            let argv = [super::path_arg(program).ok()?]
                .into_iter()
                .chain([CHILD_ARG, PROBE_ARG].map(str::to_owned))
                .collect::<Vec<_>>();
            status_of(runner.run(&wrapped(&argv).ok()?))
        };
        let status = self.program.as_deref().and_then(ask);
        let build = self.program.as_deref().and_then(build_of);
        let mut probed = self.probed.lock().unwrap_or_else(PoisonError::into_inner);
        *probed = Some((status.unwrap_or(Status::NoProgram), build));
    }

    /// `None`: not probed.
    pub fn status(&self) -> Option<Status> {
        let probed = self.probed.lock().unwrap_or_else(PoisonError::into_inner);
        probed.as_ref().map(|(status, _)| status.clone())
    }

    /// What `bwrap` starts for `argv`: our program, which becomes `argv`; without the layer `argv`.
    pub fn command(&self, mounts: &BwrapMounts, argv: &[String]) -> Vec<String> {
        self.ready()
            .and_then(|program| child(program, mounts, argv))
            .unwrap_or_else(|| argv.to_vec())
    }

    /// Our program, when the kernel has the layer and the file is still the build that was asked.
    fn ready(&self) -> Option<&Path> {
        let program = self.program.as_deref()?;
        let build = build_of(program)?;
        let probed = self.probed.lock().unwrap_or_else(PoisonError::into_inner);
        let asked = matches!(&*probed, Some((Status::Active(_), Some(old))) if *old == build);
        asked.then_some(program)
    }
}

fn build_of(program: &Path) -> Option<Build> {
    let meta = std::fs::metadata(program).ok()?;
    meta.is_file().then(|| (meta.len(), meta.modified().ok()))
}

/// What the probe says; `None`: our program gave no answer.
fn status_of(answer: io::Result<ProbeOutput>) -> Option<Status> {
    match answer {
        Ok(answer) => status_in(&answer.stderr),
        Err(e) if e.kind() == io::ErrorKind::TimedOut => Some(Status::TimedOut(e.to_string())),
        Err(_) => None,
    }
}

fn status_in(stderr: &str) -> Option<Status> {
    let version = stderr.lines().find_map(|line| line.strip_prefix(REPORT))?;
    Some(match version.trim().parse().ok()? {
        0 => Status::NoKernel,
        version if version < MIN_VERSION => Status::TooOld,
        version => Status::Active(version),
    })
}

/// `<program> CHILD_ARG [SOCKETS_ARG] <writable directory>... -- <argv>`; `None`: a path that
/// cannot be an argument (`bwrap_args` refuses such mounts itself).
fn child(program: &Path, mounts: &BwrapMounts, argv: &[String]) -> Option<Vec<String>> {
    let mut out = vec![super::path_arg(program).ok()?, CHILD_ARG.to_owned()];
    if mounts.network {
        out.push(SOCKETS_ARG.to_owned());
    }
    // The fresh ones of `bwrap_args`: `/dev/null`, `/dev/shm`, `/proc/self/...`.
    out.extend(["/dev", "/proc"].map(str::to_owned));
    let private = mounts.private_tmp.iter().map(|(_, dest)| dest);
    for dir in mounts.write_roots.iter().chain(private) {
        out.push(super::path_arg(dir).ok()?);
    }
    out.push("--".to_owned());
    out.extend(argv.iter().cloned());
    Some(out)
}

#[cfg(test)]
mod tests;
