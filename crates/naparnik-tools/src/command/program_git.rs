//! The Git the program starts itself (`/diff`, the copies of the repository), run to its end.

use std::io;
use std::process::Output;

#[cfg(any(unix, windows))]
use process_wrap::tokio::{ChildWrapper, CommandWrap};
use tokio::process::Command;

#[cfg(all(test, unix))]
#[tokio::test]
async fn git_runs_outside_the_terminals_foreground_group() {
    // Compare the child's group and pid without sending a signal to the test runner.
    let mut cmd = Command::new("sh");
    cmd.args(["-c", r#"echo $$; ps -o pgid= -p $$"#]);
    let output = git_output(cmd).await.unwrap();
    assert!(output.status.success());
    let ids = String::from_utf8(output.stdout).unwrap();
    let mut ids = ids.split_whitespace();
    assert_eq!(ids.next().unwrap(), ids.next().unwrap());
}

/// The output of `cmd` when it has ended; dropped before that, it is stopped.
///
/// On Unix Git leads its own session and process group. Ctrl+C interrupts the turn, leaving
/// an in-flight patch and its checks to finish. Cancelling Git itself stops its group.
///
/// On Windows it has a console of its own: what Git starts cannot change the one of the program.
/// Ctrl+C of the terminal does not reach it there, and `git.exe` may only start the real one, so it
/// runs in a job: a drop stops all of it, and the end is the end of all of it, not of the first
/// process alone.
pub async fn git_output(mut cmd: Command) -> io::Result<Output> {
    cmd.env(naparnik_core::tool::CHILD_COMMAND_VAR, "1");
    // On Unix only the group guard sends a signal.
    cmd.kill_on_drop(!cfg!(unix));
    let _activity = naparnik_core::tool::activity::Activity::start()?;
    finished(cmd).await
}

#[cfg(not(any(unix, windows)))]
async fn finished(mut cmd: Command) -> io::Result<Output> {
    cmd.output().await
}

#[cfg(unix)]
struct GitGroup {
    child: Box<dyn ChildWrapper>,
    done: bool,
}

#[cfg(unix)]
impl Drop for GitGroup {
    fn drop(&mut self) {
        if !self.done && self.child.id().is_some_and(|pid| pid > 1) {
            let _ = self.child.start_kill();
        }
    }
}

#[cfg(unix)]
async fn finished(cmd: Command) -> io::Result<Output> {
    use tokio::io::AsyncReadExt;

    let mut git = GitGroup {
        child: start(cmd)?,
        done: false,
    };
    drop(git.child.stdin().take());
    let mut out = git.child.stdout().take().ok_or(io::ErrorKind::BrokenPipe)?;
    let mut err = git.child.stderr().take().ok_or(io::ErrorKind::BrokenPipe)?;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    // A descendant may still hold a pipe after Git exits. Keep the leader unreaped, and
    // thus its group number reserved, until both pipes close.
    tokio::try_join!(out.read_to_end(&mut stdout), err.read_to_end(&mut stderr))?;
    // Wait for the leader directly. The group wrapper can keep waiting after reaping it.
    let status = git.child.inner_mut().wait().await;
    git.done = true;
    Ok(Output {
        status: status?,
        stdout,
        stderr,
    })
}

#[cfg(windows)]
async fn finished(cmd: Command) -> io::Result<Output> {
    Box::into_pin(start(cmd)?.wait_with_output()).await
}

#[cfg(any(unix, windows))]
fn start(mut cmd: Command) -> io::Result<Box<dyn ChildWrapper>> {
    use std::process::Stdio;

    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut wrap = CommandWrap::from(cmd);
    #[cfg(unix)]
    wrap.wrap(process_wrap::tokio::ProcessSession);
    #[cfg(windows)]
    {
        super::process::own_console_and_job(&mut wrap);
        wrap.wrap(process_wrap::tokio::KillOnDrop);
    }
    wrap.spawn()
}
