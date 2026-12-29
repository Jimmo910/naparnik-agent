//! Running a command as its own process tree (built on `process-wrap`, no `unsafe` here).
//!
//! - Unix: `sh -c <command>` (or a program with its argument list, [`Program::Argv`]) as the
//!   leader of a new session and of its process group (`ProcessSession`, `setsid`); signals go to
//!   the whole group (`killpg`). The new session has no controlling terminal, so neither the
//!   command nor anything it starts can open naparnik's terminal (`/dev/tty`) or push keystrokes
//!   into it (`TIOCSTI`). Limitation: a descendant that moves itself into another process group
//!   (`setpgid`, job control) is not reached by the group kill; it stays in the session without a
//!   terminal (under the macOS sandbox it also cannot open any terminal device).
//! - Windows: `powershell -NoProfile -NonInteractive -Command …` (or `cmd /C` when
//!   PowerShell cannot be spawned), or the program of [`Program::Argv`], inside a Job Object;
//!   killing terminates the whole job. It has a console of its own without a window, so what it
//!   does to its console (font, code page, modes) does not touch ours. Without the sandbox it
//!   could still attach to ours on purpose.
//! - Both: a guard kills the tree if the run future is dropped midway.
//!
//! stdout and stderr are the same OS pipe, so their order is exactly the order of the writes.
//! A plain thread reads the pipe and passes chunks to the async side.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use naparnik_core::background::Job;
use naparnik_core::tool::ToolContext;
use naparnik_core::winpath::resolve_windows_command;
#[cfg(unix)]
use process_wrap::tokio::ProcessSession;
use process_wrap::tokio::{ChildWrapper, CommandWrap};
#[cfg(windows)]
use process_wrap::tokio::{CreationFlags, JobObject, KillOnDrop};
// The pinned cap-std -> cap-primitives dependency enables rustix's process feature on Unix.
#[cfg(unix)]
use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
use tokio::process::Command;
use tokio::sync::mpsc;
#[cfg(unix)]
use tokio::sync::oneshot;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::output::OutputBuffer;
#[cfg(windows)]
pub(super) use super::powershell::powershell_args;
use super::{Activity, git_env, go_env};

#[cfg(windows)]
mod survivor;

/// How long to drain the pipe after the leader (Unix) or the whole job (Windows) exits.
const EXIT_GRACE: Duration = Duration::from_secs(1);
/// After SIGTERM: how long the tree may take to exit before SIGKILL (Unix).
#[cfg(unix)]
const TERM_GRACE: Duration = Duration::from_secs(2);
/// After a hard kill: how long to wait for the last output and the exit status.
const KILL_GRACE: Duration = Duration::from_millis(500);
#[cfg(unix)]
const SIGTERM: i32 = 15;
/// A console of its own without a window ([`own_console_and_job`]).
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Variables removed from the environment of every command (shared with MCP servers and checks).
pub(crate) use naparnik_core::tool::SCRUBBED_ENV;

/// The process to start.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Program<'a> {
    /// A command line for the shell (`run_command`).
    Shell(&'a str),
    /// A program and its arguments, no shell in between (checks after edits). Not empty.
    Argv(&'a [String]),
}

/// What to run.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Request<'a> {
    pub(crate) program: Program<'a>,
    pub(crate) cwd: &'a Path,
    pub(crate) timeout: Duration,
    pub(crate) max_chars: usize,
    /// Environment variables the command must not inherit ([`SCRUBBED_ENV`] for real runs).
    pub(crate) scrub_env: &'a [&'a str],
    /// Set after that: what the sandbox gives its programs for the command inside.
    pub(crate) launcher_env: &'a [(String, OsString)],
    /// Where a sandboxed command keeps what the next one needs ([`go_env`]).
    pub(crate) session_dir: Option<&'a Path>,
    /// The timeout does not apply while this is in the background.
    pub(crate) job: Option<&'a Job>,
    pub(crate) context: Option<&'a ToolContext>,
    /// Continue watching a wrapped command if its children outlive the deadline.
    #[cfg(windows)]
    pub(crate) watch: Option<&'a ToolContext>,
    /// `None`: stdin is closed, stderr goes with stdout.
    pub(crate) streams: Option<Streams<'a>>,
}

/// Files for the other two streams of a program that talks to naparnik (hooks): a file never
/// makes either side wait for the other.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Streams<'a> {
    pub(crate) stdin: &'a File,
    pub(crate) stderr: &'a File,
}

/// How a run ended.
#[derive(Debug)]
pub(crate) enum Ending {
    Exited(ExitStatus),
    TimedOut,
    Cancelled,
}

pub(crate) struct Finished {
    pub(crate) ending: Ending,
    pub(crate) output: OutputBuffer,
    /// The Windows shell exited but the job was still active at the deadline.
    pub(crate) children_running: bool,
    #[cfg(windows)]
    survivor: Option<survivor::Survivor>,
}

#[derive(Debug)]
pub(crate) enum RunError {
    Pipe(io::Error),
    Spawn(io::Error),
    Wait(io::Error),
}

/// Owns the only handle that can reap the leader. On Unix even a dead leader reserves
/// its group number until the last possible signal, including one from Drop.
struct Guard {
    child: Box<dyn ChildWrapper>,
    _activity: Activity,
    armed: bool,
    #[cfg(unix)]
    exit: oneshot::Receiver<io::Result<()>>,
}

impl Guard {
    fn new(child: Box<dyn ChildWrapper>, activity: Activity) -> io::Result<Self> {
        #[cfg(unix)]
        let (tx, exit) = oneshot::channel();
        let guard = Self {
            child,
            _activity: activity,
            armed: true,
            #[cfg(unix)]
            exit,
        };
        #[cfg(unix)]
        {
            let pid = guard.leader().ok_or(io::ErrorKind::InvalidInput)?;
            std::thread::Builder::new()
                .name("run_command-exit".into())
                .spawn(move || {
                    let _ = tx.send(observe_exit(pid));
                })?;
        }
        Ok(guard)
    }

    #[cfg(unix)]
    fn leader(&self) -> Option<Pid> {
        let id = i32::try_from(self.child.id()?).ok()?;
        Pid::from_raw(id).filter(|_| id > 1)
    }

    /// On Windows the job may outlive the shell. Wait for the whole job.
    async fn exited(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        {
            // With SIGCHLD ignored, ECHILD can mean the kernel already reaped the leader.
            (&mut self.exit)
                .await
                .map_err(io::Error::other)
                .flatten()
                .inspect_err(|_| self.armed = false)
        }
        #[cfg(windows)]
        {
            self.child.wait().await.map(|_| ())
        }
    }

    fn can_signal(&self) -> bool {
        #[cfg(unix)]
        if self.leader().is_none() {
            return false;
        }
        self.armed
    }

    fn kill(&mut self) {
        if self.can_signal() {
            let _ = self.child.start_kill();
        }
    }

    /// Disarm before the first poll, even if the wait is interrupted. On Windows a
    /// second wait on the same process returns its saved exit status.
    async fn reap(&mut self) -> io::Result<ExitStatus> {
        self.armed = false;
        self.child.inner_mut().wait().await
    }
}

#[cfg(unix)]
fn observe_exit(pid: Pid) -> io::Result<()> {
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
    loop {
        match waitid(WaitId::Pid(pid), options) {
            Ok(Some(_)) => return Ok(()),
            Ok(None) | Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Receives every piece of output as it is read, in order (for live display).
pub(crate) type OnOutput<'a> = &'a mut (dyn FnMut(&[u8]) + Send);

/// Stops the tree on cancellation or timeout. On Windows a `run_command` shell that already
/// exited at the deadline leaves the rest of its job running.
pub(crate) async fn run(
    req: Request<'_>,
    cancel: &CancellationToken,
    on_output: OnOutput<'_>,
) -> Result<Finished, RunError> {
    let mut output = OutputBuffer::for_chars(req.max_chars);
    if cancel.is_cancelled() {
        return Ok(Finished {
            ending: Ending::Cancelled,
            output,
            children_running: false,
            #[cfg(windows)]
            survivor: None,
        });
    }
    let (reader, writer) = io::pipe().map_err(RunError::Pipe)?;
    let activity = req.context.map_or_else(Activity::start, Activity::command);
    let child = match req.program {
        Program::Shell(command) => spawn_shell(command, &req, &writer)?,
        Program::Argv(argv) => spawn_argv(argv, &req, &writer)?,
    };
    // Our copy of the write end must go, or the reader never sees the end of the output.
    drop(writer);
    let mut guard = Guard::new(child, activity).map_err(RunError::Wait)?;

    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
    std::thread::Builder::new()
        .name("run_command-output".into())
        .spawn(move || pump(reader, &tx))
        .map_err(RunError::Pipe)?;

    let stop = monitor(&req, cancel, &mut guard, &mut rx, &mut output, on_output).await?;
    #[cfg(windows)]
    if matches!(stop, Some(Ending::TimedOut))
        && req.job.is_some()
        && let Some(status) = guard.child.inner_mut().try_wait().map_err(RunError::Wait)?
    {
        // The job may have emptied before the completion callback ran.
        let children_running = guard.child.try_wait().map_err(RunError::Wait)?.is_none();
        let survivor = if children_running {
            let survivor = survivor::Survivor::new(guard, req.watch);
            survivor::drain_queued(&mut rx, &mut output, on_output);
            Some(survivor)
        } else {
            guard.armed = false;
            let _ = timeout(EXIT_GRACE, drain(&mut rx, &mut output, on_output)).await;
            None
        };
        return Ok(Finished {
            ending: Ending::Exited(status),
            output,
            children_running,
            survivor,
        });
    }

    let ending = if let Some(reason) = stop {
        if matches!(reason, Ending::TimedOut)
            && let Some(job) = req.job
        {
            job.stop_token().cancel();
        }
        stop_tree(&mut guard, &mut rx, &mut output, on_output).await;
        reason
    } else {
        if timeout(EXIT_GRACE, drain(&mut rx, &mut output, on_output))
            .await
            .is_err()
        {
            guard.kill();
            let _ = timeout(KILL_GRACE, drain(&mut rx, &mut output, on_output)).await;
        }
        Ending::Exited(guard.reap().await.map_err(RunError::Wait)?)
    };
    Ok(Finished {
        ending,
        output,
        children_running: false,
        #[cfg(windows)]
        survivor: None,
    })
}

/// Keep one wait alive across output chunks, including while only descendants are running.
async fn monitor(
    req: &Request<'_>,
    cancel: &CancellationToken,
    guard: &mut Guard,
    rx: &mut mpsc::Receiver<Vec<u8>>,
    output: &mut OutputBuffer,
    on_output: OnOutput<'_>,
) -> Result<Option<Ending>, RunError> {
    let wait = guard.exited();
    tokio::pin!(wait);
    let deadline = tokio::time::sleep(req.timeout);
    tokio::pin!(deadline);
    let mut open = true;
    let mut timed = true;
    let stop = loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break Some(Ending::Cancelled),
            () = &mut deadline, if timed => {
                if req.job.is_some_and(Job::is_background) {
                    timed = false;
                    continue;
                }
                // The command may have exited while we were displaying its last output.
                tokio::select! {
                    biased;
                    status = &mut wait => {
                        status.map_err(RunError::Wait)?;
                        break None;
                    }
                    () = std::future::ready(()) => break Some(Ending::TimedOut),
                }
            }
            chunk = rx.recv(), if open => match chunk {
                Some(chunk) => {
                    output.push(&chunk);
                    on_output(&chunk);
                }
                None => open = false,
            },
            status = &mut wait => {
                status.map_err(RunError::Wait)?;
                break None;
            }
        }
    };

    Ok(stop)
}

/// Stops the whole tree: SIGTERM to the group, SIGKILL after [`TERM_GRACE`] (Unix); terminating
/// the job (Windows).
async fn stop_tree(
    guard: &mut Guard,
    rx: &mut mpsc::Receiver<Vec<u8>>,
    output: &mut OutputBuffer,
    on_output: OnOutput<'_>,
) {
    #[cfg(unix)]
    if guard.can_signal() && guard.child.signal(SIGTERM).is_ok() {
        // The handler can fill the pipe, or redirect both streams and keep working.
        let _ = timeout(TERM_GRACE, async {
            tokio::join!(guard.exited(), drain(rx, output, on_output))
        })
        .await;
    }
    // Whatever ignored SIGTERM (or everything, on Windows). An error means nothing is left.
    guard.kill();
    let _ = timeout(KILL_GRACE, guard.reap()).await;
    let _ = timeout(KILL_GRACE, drain(rx, output, on_output)).await;
}

/// Collects output until the pipe closes.
async fn drain(
    rx: &mut mpsc::Receiver<Vec<u8>>,
    output: &mut OutputBuffer,
    on_output: OnOutput<'_>,
) {
    while let Some(chunk) = rx.recv().await {
        output.push(&chunk);
        on_output(&chunk);
    }
}

/// Reads the merged output on a plain thread. A surviving Windows process may keep writing
/// after we return its shell's status. Drain those writes without retaining them.
fn pump(mut reader: io::PipeReader, tx: &mpsc::Sender<Vec<u8>>) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if tx.blocking_send(buf[..n].to_vec()).is_err() {
                    #[cfg(windows)]
                    let _ = io::copy(&mut reader, &mut io::sink());
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

/// Working directory, scrubbed environment with git's plain paths ([`git_env`]) and Go's cache
/// ([`go_env`]), closed stdin, stdout and stderr into the same pipe (with [`Request::streams`]:
/// stdin and stderr are its files).
fn configure(
    command: &mut Command,
    req: &Request<'_>,
    writer: &io::PipeWriter,
) -> Result<(), RunError> {
    let stdout = writer.try_clone().map_err(RunError::Pipe)?;
    let (stdin, stderr) = match req.streams {
        Some(files) => (
            Stdio::from(files.stdin.try_clone().map_err(RunError::Pipe)?),
            Stdio::from(files.stderr.try_clone().map_err(RunError::Pipe)?),
        ),
        None => {
            let stderr = writer.try_clone().map_err(RunError::Pipe)?;
            (Stdio::null(), Stdio::from(stderr))
        }
    };
    for name in req.scrub_env {
        command.env_remove(name);
    }
    for (name, value) in req.launcher_env {
        command.env(name, value);
    }
    let go_cache = go_env::build_cache(env_var(go_env::VAR).as_deref(), req.session_dir);
    command
        .envs(git_env::plain_paths(env_vars(), cfg!(windows)))
        .envs(go_cache)
        .env(naparnik_core::tool::CHILD_COMMAND_VAR, "1")
        .current_dir(req.cwd)
        .stdin(stdin)
        .stdout(Stdio::from(stdout))
        .stderr(stderr);
    Ok(())
}

/// A program with its arguments, each passed as one argument whatever it contains.
fn spawn_argv(
    argv: &[String],
    req: &Request<'_>,
    writer: &io::PipeWriter,
) -> Result<Box<dyn ChildWrapper>, RunError> {
    let Some((program, args)) = argv.split_first() else {
        return Err(RunError::Spawn(io::Error::from(
            io::ErrorKind::InvalidInput,
        )));
    };
    let program = argv_program(program, req.cwd, cfg!(windows), &SystemLookup);
    let mut wrap = CommandWrap::with_new(program, |c| {
        c.args(args);
    });
    configure(wrap.command_mut(), req, writer)?;
    #[cfg(unix)]
    wrap.wrap(ProcessSession);
    #[cfg(windows)]
    {
        own_console_and_job(&mut wrap);
        wrap.wrap(KillOnDrop);
    }
    wrap.spawn().map_err(RunError::Spawn)
}

/// The tree of a command (and of the program's own git, [`super::git_output`]): a job, and a console
/// apart from ours. In a shared one a command could type into our input, and what it does to the
/// console stays after it: Windows PowerShell started where the code page is 65001 is known to leave
/// a raster font (<https://github.com/microsoft/terminal/issues/280>), and the PowerShell prelude
/// changes the code page. The output goes through the pipe either way.
#[cfg(windows)]
pub(super) fn own_console_and_job(wrap: &mut CommandWrap) {
    // The flags before the job, which adds its own to them.
    wrap.wrap(CreationFlags(CREATE_NO_WINDOW)).wrap(JobObject);
}

/// Where [`argv_program`] looks: `PATH`, `PATHEXT` and the file system (a seam for tests).
pub(super) trait Lookup {
    fn var(&self, name: &str) -> Option<String>;
    fn is_file(&self, path: &Path) -> bool;
}

/// This process's environment and the real file system.
pub(super) struct SystemLookup;

impl Lookup for SystemLookup {
    fn var(&self, name: &str) -> Option<String> {
        env_var(name).and_then(|value| value.into_string().ok())
    }

    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }
}

/// This process's environment: the only place `command` reads it (through [`env_var`], and
/// the names of the variables a sandboxed command does not inherit).
pub(crate) fn env_vars() -> std::env::VarsOs {
    std::env::vars_os()
}

/// One variable of this process's environment (the `PATH` of [`SystemLookup`] and of the sandbox
/// backend lookup); on Windows names are compared ignoring ASCII case, as the OS does.
pub(crate) fn env_var(name: &str) -> Option<OsString> {
    env_vars()
        .find(|(key, _)| {
            if cfg!(windows) {
                key.eq_ignore_ascii_case(name)
            } else {
                key == name
            }
        })
        .map(|(_, value)| value)
}

/// The program to start for the first element of an argument list. On Windows (`windows`) it is
/// looked up the way a shell does ([`resolve_windows_command`]: `eslint` is `eslint.cmd`, which
/// Windows itself would not find); relative directories in both the command and `PATH`
/// start at `cwd`, where the process starts. Keep that base even on a miss.
pub(super) fn argv_program(
    program: &str,
    cwd: &Path,
    windows: bool,
    lookup: &dyn Lookup,
) -> PathBuf {
    if windows {
        // Recognize Windows drive and network paths on every host (including in tests).
        let in_cwd = |candidate: &Path| {
            let name = candidate.to_string_lossy();
            if name.starts_with(r"\\") || name.get(1..2) == Some(":") {
                candidate.to_path_buf()
            } else {
                cwd.join(candidate)
            }
        };
        let path = lookup.var("PATH");
        let pathext = lookup.var("PATHEXT");
        if let Some(found) =
            resolve_windows_command(program, path.as_deref(), pathext.as_deref(), &|p| {
                lookup.is_file(&in_cwd(p))
            })
        {
            return in_cwd(&found);
        }
        if program.contains(['/', '\\']) {
            return in_cwd(Path::new(program));
        }
    }
    PathBuf::from(program)
}

#[cfg(unix)]
fn spawn_shell(
    command: &str,
    req: &Request<'_>,
    writer: &io::PipeWriter,
) -> Result<Box<dyn ChildWrapper>, RunError> {
    let mut wrap = CommandWrap::with_new("sh", |c| {
        c.arg("-c").arg(command);
    });
    configure(wrap.command_mut(), req, writer)?;
    wrap.wrap(ProcessSession);
    // `wrap` (and the pipe copies its command holds) is dropped on return.
    wrap.spawn().map_err(RunError::Spawn)
}

#[cfg(windows)]
fn spawn_shell(
    command: &str,
    req: &Request<'_>,
    writer: &io::PipeWriter,
) -> Result<Box<dyn ChildWrapper>, RunError> {
    let mut powershell = CommandWrap::with_new("powershell", |c| {
        c.args(powershell_args(command));
    });
    configure(powershell.command_mut(), req, writer)?;
    own_console_and_job(&mut powershell);
    powershell.wrap(KillOnDrop);
    match powershell.spawn() {
        Ok(child) => Ok(child),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            drop(powershell);
            let mut cmd = CommandWrap::with_new("cmd", |c| {
                // cmd.exe parses its command line itself: pass the command untouched.
                c.arg("/C").raw_arg(command);
            });
            configure(cmd.command_mut(), req, writer)?;
            own_console_and_job(&mut cmd);
            cmd.wrap(KillOnDrop);
            cmd.spawn().map_err(RunError::Spawn)
        }
        Err(e) => Err(RunError::Spawn(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(program: Program<'_>) -> Request<'_> {
        Request {
            program,
            cwd: Path::new("."),
            timeout: Duration::from_secs(1),
            max_chars: 1000,
            scrub_env: SCRUBBED_ENV,
            launcher_env: &[],
            session_dir: None,
            job: None,
            context: None,
            #[cfg(windows)]
            watch: None,
            streams: None,
        }
    }

    #[tokio::test]
    async fn cancelled_before_spawn_returns_empty_output() {
        if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
            return;
        }
        let cancel = CancellationToken::new();
        cancel.cancel();
        let argv = ["no-such-program".to_owned()];
        let req = request(Program::Argv(&argv));
        let result = run(req, &cancel, &mut |_| unreachable!()).await.unwrap();
        assert!(matches!(result.ending, Ending::Cancelled));
        assert_eq!(result.output.render(1000, super::super::output::decode), "");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn observing_exit_keeps_the_leader_waitable_until_the_guard_disarms() {
        if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
            return;
        }
        let command = "exit 7";
        let req = request(Program::Shell(command));
        let (_reader, writer) = io::pipe().unwrap();
        let child = spawn_shell(command, &req, &writer).unwrap();
        let mut guard = Guard::new(child, Activity::start()).unwrap();
        let pid = guard.leader().unwrap();
        guard.exited().await.unwrap();
        let flags = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
        assert!(waitid(WaitId::Pid(pid), flags).unwrap().is_some());
        assert!(guard.can_signal());
        assert_eq!(guard.reap().await.unwrap().code(), Some(7));
        assert!(!guard.can_signal());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_observer_error_disarms_the_guard_before_drop() {
        if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
            return;
        }
        let command = "exit 0";
        let req = request(Program::Shell(command));
        let (_reader, writer) = io::pipe().unwrap();
        let child = spawn_shell(command, &req, &writer).unwrap();
        // Emulate automatic reaping without changing SIGCHLD for the other tests.
        let (tx, exit) = oneshot::channel();
        let mut guard = Guard {
            child,
            _activity: Activity::start(),
            exit,
            armed: true,
        };
        tx.send(Err(rustix::io::Errno::CHILD.into())).unwrap();
        assert!(guard.exited().await.is_err());
        let armed = guard.can_signal();
        guard.reap().await.unwrap();
        assert!(!armed);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_exit_during_a_slow_output_callback_wins_over_the_deadline() {
        if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
            return;
        }
        // Let the reader deliver the line before the shell exits.
        let req = request(Program::Shell("echo x; sleep 0.1; exit 7"));
        let result = run(req, &CancellationToken::new(), &mut |_| {
            std::thread::sleep(Duration::from_millis(1500));
        })
        .await
        .unwrap();
        assert!(matches!(result.ending, Ending::Exited(s) if s.code() == Some(7)));
    }

    /// A fake `PATH` / `PATHEXT` and file system; paths compared as Windows does (case and
    /// separator ignored).
    struct FakeLookup {
        path: &'static str,
        files: Vec<&'static str>,
    }

    fn norm(path: &str) -> String {
        path.replace('\\', "/").to_lowercase()
    }

    impl Lookup for FakeLookup {
        fn var(&self, name: &str) -> Option<String> {
            (name == "PATH").then(|| self.path.to_owned())
        }

        fn is_file(&self, path: &Path) -> bool {
            let path = norm(&path.to_string_lossy());
            self.files.iter().any(|f| norm(f) == path)
        }
    }

    /// On Windows the program of a check is looked up through `PATH` and `PATHEXT` (npm
    /// installs `eslint.cmd` next to a shell script `eslint`), a relative one with a directory in
    /// the run's working directory; elsewhere it is started as written. Runs on every OS.
    #[test]
    fn a_check_program_is_found_through_pathext_on_windows() {
        let lookup = FakeLookup {
            path: r"C:\Windows;C:\npm",
            files: vec![
                r"C:\npm\eslint",
                r"C:\npm\eslint.cmd",
                r"C:\Windows\where.exe",
                "C:/proj/node_modules/.bin/tsc.cmd",
                r"D:\tools\lint.bat",
            ],
        };
        let cwd = Path::new("C:/proj");
        let find =
            |program: &str| norm(&argv_program(program, cwd, true, &lookup).to_string_lossy());
        assert_eq!(find("eslint"), "c:/npm/eslint.cmd");
        assert_eq!(find("where"), "c:/windows/where.exe");
        assert_eq!(
            find("node_modules/.bin/tsc"),
            "c:/proj/node_modules/.bin/tsc.cmd"
        );
        assert_eq!(find(r"D:\tools\lint"), "d:/tools/lint.bat");
        // Not found: as written (the error names it).
        assert_eq!(find("missing"), "missing");
        // Elsewhere: as written, nothing looked up.
        assert_eq!(
            argv_program("eslint", cwd, false, &lookup),
            PathBuf::from("eslint")
        );
    }

    #[test]
    fn a_missing_check_with_a_directory_stays_relative_to_the_project_on_windows() {
        let lookup = FakeLookup {
            path: r"C:\npm",
            files: vec!["bin/missing.exe", "C:/npm/missing.exe"],
        };
        let cwd = Path::new("C:/proj");
        for name in ["bin/missing", r"bin\missing", "bin/lint.custom"] {
            let program = argv_program(name, cwd, true, &lookup);
            assert_eq!(program, cwd.join(name));
        }
    }

    #[test]
    fn relative_path_entries_start_in_the_check_directory() {
        let lookup = FakeLookup {
            path: r"node_modules\.bin;C:\npm",
            files: vec!["C:/proj/node_modules/.bin/eslint.cmd", r"C:\npm\eslint.cmd"],
        };
        let found = argv_program("eslint", Path::new("C:/proj"), true, &lookup);
        assert_eq!(
            norm(&found.to_string_lossy()),
            "c:/proj/node_modules/.bin/eslint.cmd"
        );
    }

    #[test]
    fn child_marker_is_set_after_scrubbing_and_launcher_settings() {
        let marker = "NAPARNIK_CHILD_COMMAND";
        let req = Request {
            scrub_env: &[marker],
            launcher_env: &[(marker.to_owned(), OsString::from("override"))],
            ..request(Program::Shell("echo test"))
        };
        let (_, writer) = io::pipe().unwrap();
        let mut cmd = Command::new("unused");
        configure(&mut cmd, &req, &writer).unwrap();
        assert!(
            cmd.as_std()
                .get_envs()
                .any(|(k, v)| k == marker && v == Some(std::ffi::OsStr::new("1")))
        );
    }

    #[test]
    fn the_api_key_variables_are_scrubbed() {
        assert!(SCRUBBED_ENV.contains(&"NAPARNIK_API_KEY"));
        assert!(SCRUBBED_ENV.contains(&"NAPARNIK_API_KEY_FILE"));
    }

    /// The scrub list is a parameter, so a variable the test process already has (cargo sets
    /// `CARGO_PKG_NAME` for test runs) shows the mechanism without touching our environment.
    #[cfg(unix)]
    #[tokio::test]
    async fn scrubbed_variables_do_not_reach_the_command() {
        let dir = std::env::temp_dir();
        let printenv = |scrub_env: &'static [&'static str]| {
            let dir = dir.clone();
            async move {
                let req = Request {
                    program: Program::Shell("printenv CARGO_PKG_NAME; echo end"),
                    cwd: &dir,
                    timeout: Duration::from_secs(10),
                    max_chars: 1000,
                    scrub_env,
                    launcher_env: &[],
                    session_dir: None,
                    job: None,
                    context: None,
                    streams: None,
                };
                let finished = run(req, &CancellationToken::new(), &mut |_| {})
                    .await
                    .unwrap();
                finished.output.render(1000, super::super::output::decode)
            }
        };
        assert_eq!(printenv(&[]).await, "naparnik-tools\nend\n");
        assert_eq!(printenv(&["CARGO_PKG_NAME"]).await, "end\n");
    }
}
