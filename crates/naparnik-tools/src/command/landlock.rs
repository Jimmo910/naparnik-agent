//! The program started inside `bwrap` to run one command under Landlock (what it adds and when it
//! is used: [`naparnik_core::sandbox::bwrap::landlock`]). It takes the rights away from itself and
//! becomes the command, so the process tree, the output and the exit code are the command's own.
//!
//! When the kernel refuses the rules the command runs without them: `bwrap` around it is in force
//! either way, and `naparnik doctor` says which layers there are.

use std::ffi::{OsStr, OsString};
use std::io::{self, Write as _};
use std::os::unix::process::CommandExt as _;
use std::process::Command;

use landlock::{
    ABI, AccessFs, CompatLevel, Compatible, LandlockStatus, PathBeneath, PathFd, Ruleset,
    RulesetAttr, RulesetCreatedAttr, RulesetError, Scope,
};
use naparnik_core::sandbox::bwrap::landlock::{CHILD_ARG, PROBE_ARG, REPORT, SOCKETS_ARG};

/// The exit codes of shells for a command that is not there and one that cannot be started.
const NOT_FOUND: u8 = 127;
const NOT_STARTED: u8 = 126;

/// Becomes the command when this process was started for one (returns only an exit code, when that
/// failed); `None`: an ordinary start of the program. Call first in `main`, while there is one
/// thread: the rules hold for the calling thread and what it starts.
pub fn child_main() -> Option<u8> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != CHILD_ARG {
        return None;
    }
    let args: Vec<OsString> = args.collect();
    if args.first().is_some_and(|arg| arg == PROBE_ARG) {
        let _ = writeln!(io::stderr(), "{REPORT}{}", kernel_version());
        return Some(0);
    }
    Some(run(&args))
}

/// `[SOCKETS_ARG] <writable directory>... -- <program> <arguments...>`.
fn run(args: &[OsString]) -> u8 {
    let mut parts = args.splitn(2, |arg| arg == "--");
    let options = parts.next().unwrap_or_default();
    let Some([program, args @ ..]) = parts.next() else {
        return NOT_STARTED;
    };
    let (sockets, dirs): (Vec<&OsString>, Vec<&OsString>) =
        options.iter().partition(|arg| *arg == SOCKETS_ARG);
    // See the module's description: no rules is not a reason to refuse the command.
    let _ = restrict(&dirs, !sockets.is_empty());
    let error = Command::new(program).args(args).exec();
    let _ = writeln!(io::stderr(), "{}: {error}", program.display());
    if error.kind() == io::ErrorKind::NotFound {
        NOT_FOUND
    } else {
        NOT_STARTED
    }
}

/// Every write outside `dirs` is refused from now on; inside them everything is allowed but
/// making a Unix socket without `sockets`. A right or scope this kernel does not know is left
/// out, except renames between directories: without them there are no rules at all.
fn restrict(dirs: &[impl AsRef<OsStr>], sockets: bool) -> Result<(), RulesetError> {
    // `V3` is the last version with a right to write files; the later ones are about devices (the
    // mounts are `nodev`), socket files (the filter, or allowed with the network) and TCP.
    let writes = AccessFs::from_write(ABI::V3);
    let mut allowed = writes;
    if !sockets {
        allowed.remove(AccessFs::MakeSock);
    }
    let mut rules = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_write(ABI::V2))?
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(writes)?
        .scope(Scope::AbstractUnixSocket)?
        .scope(Scope::Signal)?
        .create()?;
    for dir in dirs {
        // A directory that went away meanwhile needs no rule.
        if let Ok(dir) = PathFd::new(dir.as_ref()) {
            rules = rules.add_rule(PathBeneath::new(dir, allowed))?;
        }
    }
    rules.restrict_self()?;
    Ok(())
}

/// The version of the kernel's Landlock, 0 without one. The crate tells it only after a
/// restriction, so this process (which does nothing more) gets one.
fn kernel_version() -> i32 {
    let status = Ruleset::default()
        .handle_access(AccessFs::MakeBlock)
        .and_then(Ruleset::create)
        .and_then(landlock::RulesetCreated::restrict_self)
        .map(|done| done.landlock);
    match status {
        Ok(LandlockStatus::Available {
            effective_abi,
            kernel_abi,
        }) => kernel_abi.unwrap_or(effective_abi as i32),
        _ => 0,
    }
}
