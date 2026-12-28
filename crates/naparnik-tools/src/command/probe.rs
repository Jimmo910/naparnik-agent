//! The sandbox probe: the one process the sandbox itself starts, run here with the other
//! processes of the program (the core only builds its argument list and reads its result,
//! `naparnik_core::sandbox::ProbeRunner`).

use std::cell::Cell;
use std::ffi::OsString;
use std::io;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use naparnik_core::config::SandboxMode;
use naparnik_core::sandbox::loader_env::is_loader_env;
use naparnik_core::sandbox::{
    self, CommandSandbox, ProbeOutput, ProbeRunner, SandboxBackend, SandboxPolicy,
};
use tokio::process::Command;

use super::process::{env_var, env_vars};
use crate::text;

/// How long one program of a probe may take; one that takes longer has failed. Generous: a cold
/// disk or a loaded machine must not leave a session without isolation.
const PROBE_LIMIT: Duration = Duration::from_secs(60);

/// Runs a probe as a plain child process: stdin and stdout closed, stderr captured, waited for
/// up to [`PROBE_LIMIT`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemProbeRunner;

impl ProbeRunner for SystemProbeRunner {
    fn run(&self, argv: &[String]) -> io::Result<ProbeOutput> {
        run_within(argv, PROBE_LIMIT)
    }
}

/// The runner of one sandbox, whose backend may start several programs: after one that did not
/// end within `limit` it starts no other, so that a stuck probe costs the limit once.
struct SandboxProbe {
    limit: Duration,
    stuck: Cell<bool>,
}

impl SandboxProbe {
    fn new(limit: Duration) -> Self {
        Self {
            limit,
            stuck: Cell::new(false),
        }
    }
}

impl ProbeRunner for SandboxProbe {
    fn run(&self, argv: &[String]) -> io::Result<ProbeOutput> {
        if self.stuck.get() {
            return Err(timed_out(self.limit));
        }
        let output = run_within(argv, self.limit);
        let stuck = |e: &io::Error| e.kind() == io::ErrorKind::TimedOut;
        self.stuck.set(output.as_ref().is_err_and(stuck));
        output
    }
}

fn timed_out(limit: Duration) -> io::Error {
    let why = text::probe_timed_out(limit.as_secs());
    io::Error::new(io::ErrorKind::TimedOut, why)
}

/// The variables of the dynamic loader among `vars`.
fn loader_vars(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<(String, OsString)> {
    vars.filter_map(|(name, value)| Some((name.into_string().ok()?, value)))
        .filter(|(name, _)| is_loader_env(name))
        .collect()
}

/// `program` without the key and its pipe's marker, like every child of the program, and without
/// `loader_vars`: it sets a sandbox up.
fn launcher(program: &str, loader_vars: &[(String, OsString)]) -> Command {
    let mut cmd = Command::new(program);
    let loader = loader_vars.iter().map(|(name, _)| name.as_str());
    for name in naparnik_core::tool::SCRUBBED_ENV
        .iter()
        .copied()
        .chain(loader)
    {
        cmd.env_remove(name);
    }
    cmd.env(naparnik_core::tool::CHILD_COMMAND_VAR, "1");
    cmd
}

/// Runs `argv`; what has not ended within `limit` is killed.
fn run_within(argv: &[String], limit: Duration) -> io::Result<ProbeOutput> {
    let Some((program, args)) = argv.split_first() else {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    };
    let mut cmd = launcher(program, &loader_vars(env_vars()));
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let work = async move {
        let _activity = naparnik_core::tool::activity::Activity::start()?;
        let output = cmd.spawn()?.wait_with_output();
        let output = tokio::time::timeout(limit, output).await;
        output.unwrap_or_else(|_| Err(timed_out(limit)))
    };
    let run = move || {
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        runtime.enable_all().build()?.block_on(work)
    };
    // The caller's thread may belong to a runtime, and there no other one can be waited for.
    let out = match std::thread::spawn(run).join() {
        Ok(out) => out?,
        Err(panic) => std::panic::resume_unwind(panic),
    };
    Ok(ProbeOutput {
        success: out.status.success(),
        status: out.status.to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// The sandbox backend of this OS for `policy` (`bwrap` from its fixed locations or this
/// process's `PATH`, never from the project root or a write root of `policy`; masking the
/// sockets this process's environment names: `sandbox::bwrap::masks::from_env`; on Linux with this
/// program for the second layer: `sandbox::bwrap::landlock`; the loader's variables of this process
/// reach only the commands: `sandbox::loader_env`).
///
/// On Windows the user has to switch it on (`[sandbox] windows`).
pub fn platform_backend(policy: &SandboxPolicy) -> Arc<dyn SandboxBackend> {
    #[cfg(windows)]
    if policy.windows {
        return Arc::new(super::windows::WindowsBackend::new());
    }
    let mut untrusted = vec![policy.project_root.clone()];
    untrusted.extend(policy.write_roots.iter().cloned());
    let home = sandbox::home_dir();
    let masks = sandbox::bwrap::masks::from_env(&env_var, home.as_deref(), &policy.write_roots);
    let own = std::env::current_exe().ok();
    let loader = loader_vars(env_vars());
    sandbox::platform_backend(env_var("PATH").as_deref(), &untrusted, masks, own, loader)
}

/// The session's command sandbox: the backend of this OS, probed once here. Commands see the
/// directories of tools this process's environment names (`sandbox::bwrap::view::tool_dirs`).
pub fn command_sandbox(mode: SandboxMode, mut policy: SandboxPolicy) -> CommandSandbox {
    policy.tool_dirs = sandbox::bwrap::view::tool_dirs(&env_var);
    #[cfg(unix)]
    {
        policy.directory_probe = Some(sandbox::listing::DirectoryProbe(directory_access));
    }
    let backend = platform_backend(&policy);
    CommandSandbox::new(mode, policy, backend, &SandboxProbe::new(PROBE_LIMIT))
}

#[cfg(unix)]
fn directory_access(dir: &std::path::Path, error: &io::Error) -> Option<(bool, bool)> {
    use std::os::unix::fs::MetadataExt;

    use rustix::fs::{Access, AtFlags, CWD, accessat};
    use rustix::io::Errno;

    if error.raw_os_error() != Some(Errno::ACCESS.raw_os_error()) {
        return None;
    }
    let meta = dir.metadata().ok()?;
    if !meta.is_dir() {
        return None;
    }
    let owned = meta.uid() == rustix::process::geteuid().as_raw();
    let searchable = match accessat(CWD, dir, Access::EXEC_OK, AtFlags::EACCESS) {
        Ok(()) => true,
        Err(Errno::ACCESS) => false,
        Err(_) => return None,
    };
    Some((owned, searchable))
}

// The tests run Unix programs: on other targets the module is not built at all (no unused
// import there).
#[cfg(all(test, unix))]
mod tests {
    use naparnik_core::sandbox::bwrap::BwrapBackend;
    use naparnik_core::sandbox::{Prepared, Reads, SandboxState};

    use super::*;

    /// Starts a program that does not end instead of the one it is asked for.
    struct Stuck(SandboxProbe);

    impl ProbeRunner for Stuck {
        fn run(&self, _argv: &[String]) -> io::Result<ProbeOutput> {
            self.0.run(&["sleep", "600"].map(str::to_owned))
        }
    }

    fn stuck() -> Stuck {
        Stuck(SandboxProbe::new(Duration::from_millis(100)))
    }

    /// Also on a thread of a runtime, as at the start of a session.
    #[tokio::test]
    async fn a_probe_that_does_not_end_fails_and_no_other_follows() {
        let probe = stuck();
        let error = probe.run(&[]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(error.to_string(), text::probe_timed_out(0));
        assert!(probe.0.run(&["true".to_owned()]).is_err());
    }

    /// The sandbox whose commands may read `readable`, after a probe that does not end.
    fn after_a_stuck_probe(mode: SandboxMode, readable: &[&str]) -> CommandSandbox {
        let backend = BwrapBackend::with_program(Some("/usr/bin/bwrap".into()));
        let policy = SandboxPolicy {
            readable: readable.iter().map(Into::into).collect(),
            ..SandboxPolicy::default()
        };
        CommandSandbox::new(mode, policy, Arc::new(backend), &stuck())
    }

    /// The start of the session says that no command runs: to the user the line of `doctor` with
    /// the probe's reason, to the model the reason with `for_model` in it.
    fn assert_said_at_the_start(sandbox: &CommandSandbox, for_model: &str) {
        let problem = sandbox.problem().unwrap_or_default();
        assert!(problem.contains(&text::probe_timed_out(0)), "{problem}");
        assert!(problem.contains("перезапустите naparnik"), "{problem}");
        assert_eq!(sandbox.start_warnings(), [problem]);
        let reads = sandbox.preamble().map(|facts| facts.reads);
        assert!(
            matches!(reads, Some(Reads::NoCommandRuns(why)) if why.contains(for_model)),
            "{reads:?}"
        );
    }

    /// No command runs without isolation because the narrow view hangs.
    #[test]
    fn a_stuck_probe_of_the_narrow_view_refuses_commands_in_every_mode() {
        let why = text::probe_timed_out(0);
        for mode in [SandboxMode::Auto, SandboxMode::Required] {
            let sandbox = after_a_stuck_probe(mode, &[]);
            assert_eq!(sandbox.state(), SandboxState::Active);
            let Prepared::Refused(refusal) = sandbox.prepare(&["true".to_owned()]) else {
                panic!("a command would run");
            };
            for part in [why.as_str(), "readable = [\"/\"]"] {
                assert!(refusal.screen.contains(part), "{}", refusal.screen);
            }
            assert_said_at_the_start(&sandbox, "readable = [\"/\"]");
        }
    }

    /// Nor because the start with the whole file system hangs.
    #[test]
    fn a_stuck_probe_with_the_whole_file_system_refuses_commands_in_every_mode() {
        let why = text::probe_timed_out(0);
        for mode in [SandboxMode::Auto, SandboxMode::Required] {
            let sandbox = after_a_stuck_probe(mode, &["/"]);
            assert_eq!(sandbox.state(), SandboxState::Active);
            let Prepared::Refused(refusal) = sandbox.prepare(&["true".to_owned()]) else {
                panic!("a command would run");
            };
            for part in [why.as_str(), "mode = \"off\""] {
                assert!(refusal.screen.contains(part), "{}", refusal.screen);
            }
            assert_said_at_the_start(&sandbox, "did not end in time");
        }
    }

    /// A probe starts a launcher of the sandbox: none of the loader's variables goes along.
    #[test]
    fn a_probe_starts_without_the_variables_of_the_loader() {
        let vars = [("LD_PRELOAD", "/p/a.so"), ("PATH", "/bin")]
            .map(|(name, value)| (OsString::from(name), OsString::from(value)));
        let loader = loader_vars(vars.into_iter());
        assert_eq!(
            loader,
            [("LD_PRELOAD".to_owned(), OsString::from("/p/a.so"))]
        );
        let cmd = launcher("true", &loader);
        let removed: Vec<_> = cmd.as_std().get_envs().collect();
        assert!(removed.contains(&(std::ffi::OsStr::new("LD_PRELOAD"), None)));
        assert!(removed.iter().all(|(name, _)| *name != "PATH"));
    }

    #[test]
    fn the_runner_reports_success_status_and_stderr() {
        let argv = ["sh", "-c", "echo out; echo err-text >&2; exit 3"].map(str::to_owned);
        let out = SystemProbeRunner.run(&argv).unwrap();
        assert!(!out.success);
        assert!(out.status.contains('3'), "{}", out.status);
        assert_eq!(out.stderr, "err-text\n");
        let ok = SystemProbeRunner.run(&["true".to_owned()]).unwrap();
        assert!(ok.success);
        assert!(SystemProbeRunner.run(&[]).is_err());
        assert!(
            SystemProbeRunner
                .run(&["/nonexistent/naparnik-probe".to_owned()])
                .is_err()
        );
    }
}
