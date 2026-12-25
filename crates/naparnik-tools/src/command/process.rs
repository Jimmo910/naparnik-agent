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
//! - Both: `KillOnDrop`, and a guard that kills the tree if the run future is dropped midway.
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
use naparnik_core::winpath::resolve_windows_command;
#[cfg(unix)]
use process_wrap::tokio::ProcessSession;
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
#[cfg(windows)]
use process_wrap::tokio::{CreationFlags, JobObject};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::output::OutputBuffer;
use super::{git_env, go_env};

/// After the shell exits: how long to wait for processes it left in the background to close the
/// output before they are killed.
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

#[derive(Debug)]
pub(crate) struct Finished {
    pub(crate) ending: Ending,
    pub(crate) output: OutputBuffer,
}

#[derive(Debug)]
pub(crate) enum RunError {
    Pipe(io::Error),
    Spawn(io::Error),
    Wait(io::Error),
}

/// Kills the tree on drop unless the run reached a clean end.
struct Guard {
    child: Box<dyn ChildWrapper>,
    done: bool,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.child.start_kill();
        }
    }
}

/// Receives every piece of output as it is read, in order (for live display).
pub(crate) type OnOutput<'a> = &'a mut (dyn FnMut(&[u8]) + Send);

/// Runs the command until it exits, the timeout fires or `cancel` is triggered; in the last two
/// cases the whole process tree is stopped and the output collected so far is returned.
pub(crate) async fn run(
    req: Request<'_>,
    cancel: &CancellationToken,
    on_output: OnOutput<'_>,
) -> Result<Finished, RunError> {
    let (reader, writer) = io::pipe().map_err(RunError::Pipe)?;
    let child = match req.program {
        Program::Shell(command) => spawn_shell(command, &req, &writer)?,
        Program::Argv(argv) => spawn_argv(argv, &req, &writer)?,
    };
    // Our copy of the write end must go, or the reader never sees the end of the output.
    drop(writer);
    let mut guard = Guard { child, done: false };

    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
    std::thread::Builder::new()
        .name("run_command-output".into())
        .spawn(move || pump(reader, &tx))
        .map_err(RunError::Pipe)?;

    let mut output = OutputBuffer::for_chars(req.max_chars);
    let ending = {
        let mut wait = guard.child.wait();
        let deadline = tokio::time::sleep(req.timeout);
        tokio::pin!(deadline);
        let mut open = true;
        let mut timed = true;
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break Ending::Cancelled,
                () = &mut deadline, if timed => {
                    if !req.job.is_some_and(Job::is_background) {
                        break Ending::TimedOut;
                    }
                    timed = false;
                }
                chunk = rx.recv(), if open => match chunk {
                    Some(chunk) => {
                        output.push(&chunk);
                        on_output(&chunk);
                    }
                    None => open = false,
                },
                status = &mut wait => break Ending::Exited(status.map_err(RunError::Wait)?),
            }
        }
    };

    match ending {
        Ending::Exited(_) => {
            if !drain(&mut rx, &mut output, on_output, EXIT_GRACE).await {
                // Background processes still hold the output open: stop them.
                let _ = guard.child.start_kill();
                drain(&mut rx, &mut output, on_output, KILL_GRACE).await;
            }
        }
        Ending::TimedOut | Ending::Cancelled => {
            stop_tree(guard.child.as_mut(), &mut rx, &mut output, on_output).await;
        }
    }
    guard.done = true;
    Ok(Finished { ending, output })
}

/// Stops the whole tree: SIGTERM to the group, SIGKILL after [`TERM_GRACE`] (Unix); terminating
/// the job (Windows).
async fn stop_tree(
    child: &mut dyn ChildWrapper,
    rx: &mut mpsc::Receiver<Vec<u8>>,
    output: &mut OutputBuffer,
    on_output: OnOutput<'_>,
) {
    #[cfg(unix)]
    {
        if child.signal(SIGTERM).is_ok() {
            let _ = tokio::time::timeout(TERM_GRACE, async {
                let _ = child.wait().await;
                while let Some(chunk) = rx.recv().await {
                    output.push(&chunk);
                    on_output(&chunk);
                }
            })
            .await;
        }
    }
    // Whatever ignored SIGTERM (or everything, on Windows). An error means nothing is left.
    let _ = child.start_kill();
    let _ = tokio::time::timeout(KILL_GRACE, child.wait()).await;
    drain(rx, output, on_output, KILL_GRACE).await;
}

/// Collects output until the pipe closes (`true`) or `grace` runs out (`false`).
async fn drain(
    rx: &mut mpsc::Receiver<Vec<u8>>,
    output: &mut OutputBuffer,
    on_output: OnOutput<'_>,
    grace: Duration,
) -> bool {
    tokio::time::timeout(grace, async {
        while let Some(chunk) = rx.recv().await {
            output.push(&chunk);
            on_output(&chunk);
        }
    })
    .await
    .is_ok()
}

/// Reads the merged output on a plain thread. It ends when every writer has closed the pipe or
/// the receiver is gone (checked after each read).
fn pump(mut reader: io::PipeReader, tx: &mpsc::Sender<Vec<u8>>) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if tx.blocking_send(buf[..n].to_vec()).is_err() {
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
    own_console_and_job(&mut wrap);
    wrap.wrap(KillOnDrop);
    wrap.spawn().map_err(RunError::Spawn)
}

/// The tree of a command (and of the program's own git, [`super::git_output`]): a job, and a console
/// apart from ours. In a shared one a command could type into our input, and what it does to the
/// console stays after it: Windows PowerShell started where the code page is 65001 is known to leave
/// a raster font (<https://github.com/microsoft/terminal/issues/280>), and [`POWERSHELL_PRELUDE`]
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
/// Windows itself would not find); a relative program with a directory
/// (`node_modules/.bin/eslint`) is relative to `cwd`, where the process starts. Not found, or
/// elsewhere: as written.
pub(super) fn argv_program(
    program: &str,
    cwd: &Path,
    windows: bool,
    lookup: &dyn Lookup,
) -> PathBuf {
    if windows {
        let has_dir = program.contains(['/', '\\']);
        let absolute = program.starts_with(['/', '\\']) || program.get(1..2) == Some(":");
        let program = if has_dir && !absolute {
            cwd.join(program).to_string_lossy().into_owned()
        } else {
            program.to_owned()
        };
        let path = lookup.var("PATH");
        let pathext = lookup.var("PATHEXT");
        if let Some(found) =
            resolve_windows_command(&program, path.as_deref(), pathext.as_deref(), &|p| {
                lookup.is_file(p)
            })
        {
            return found;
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
    wrap.wrap(ProcessSession).wrap(KillOnDrop);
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

/// Before the model's command: no progress records ("Preparing modules for first use.", the bars
/// of `Invoke-WebRequest`): with stderr redirected, Windows PowerShell may write them there as
/// CLIXML (`#< CLIXML <Objs …>`), which would reach the screen and the model. Then PowerShell's
/// own output in UTF-8 (native programs keep their code page; see `output::decode`); that part
/// fails quietly where there is no console.
#[cfg(any(windows, test))]
const POWERSHELL_PRELUDE: &str = "$ProgressPreference = 'SilentlyContinue'\n\
     try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
     $OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}\n";

/// After the model's command: `-Command` turns a failing last statement into exit code 1, also
/// when it is a program that exited with its own code (`git` with 128); that code is passed
/// through instead. A failing cmdlet stays 1, a successful end 0, an `exit N` of the command wins.
#[cfg(any(windows, test))]
const POWERSHELL_EPILOGUE: &str =
    "\nif (-not $?) { if ($LASTEXITCODE) { exit $LASTEXITCODE }; exit 1 }\n";

/// The arguments of `powershell` for a model command: no profile, no prompts, plain text on the
/// redirected streams, and the script (prelude, command, epilogue) as `-Command`.
///
/// Not `-EncodedCommand`: Windows PowerShell 5.1 started with an encoded command, not interactive
/// and with stderr redirected assumes a PowerShell parent and writes its error stream as CLIXML,
/// `-OutputFormat Text` notwithstanding (a real Windows 11 run showed `#< CLIXML` errors with
/// it). The script is one argument; the standard library quotes it by the rules powershell.exe
/// parses its command line with, so it arrives unchanged (UTF-16, no code page).
#[cfg(any(windows, test))]
pub(crate) fn powershell_args(command: &str) -> [String; 6] {
    [
        "-NoProfile",
        "-NonInteractive",
        "-OutputFormat",
        "Text",
        "-Command",
        &powershell_script(command),
    ]
    .map(str::to_owned)
}

/// The script `powershell` runs for `command`.
#[cfg(any(windows, test))]
fn powershell_script(command: &str) -> String {
    format!("{POWERSHELL_PRELUDE}{command}{POWERSHELL_EPILOGUE}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real Windows runs: `dir` printed `#< CLIXML` and the progress record "Preparing modules
    /// for first use."; with `-EncodedCommand` (and `-OutputFormat Text`) `Get-Item nope` still
    /// came as CLIXML. The command goes as plain `-Command` text after a prelude that switches
    /// progress records off, and an epilogue passes a failing program's exit code through.
    #[test]
    fn powershell_runs_the_command_as_text_without_progress_records() {
        let args = powershell_args("git status; dir \"C:\\Program Files\\\"");
        assert_eq!(
            args[..5],
            [
                "-NoProfile",
                "-NonInteractive",
                "-OutputFormat",
                "Text",
                "-Command"
            ]
        );
        assert!(
            !args
                .iter()
                .any(|a| a.eq_ignore_ascii_case("-EncodedCommand"))
        );
        let script = &args[5];
        assert!(
            script.starts_with("$ProgressPreference = 'SilentlyContinue'\n"),
            "{script}"
        );
        assert!(script.contains("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8"));
        assert!(
            script.contains("} catch {}\ngit status; dir \"C:\\Program Files\\\"\nif (-not $?)"),
            "{script}"
        );
        assert!(
            script.ends_with(
                "\nif (-not $?) { if ($LASTEXITCODE) { exit $LASTEXITCODE }; exit 1 }\n"
            ),
            "{script}"
        );
        assert_eq!(
            *script,
            powershell_script("git status; dir \"C:\\Program Files\\\"")
        );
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
