//! The Git the program starts itself (`/diff`, the copies of the repository), run to its end.

use std::io;
use std::process::Output;

use tokio::process::Command;

/// The output of `cmd` when it has ended; dropped before that, it is stopped.
///
/// On Windows it has a console of its own: what Git starts cannot change the one of the program.
/// Ctrl+C of the terminal does not reach it there, and `git.exe` may only start the real one, so it
/// runs in a job: a drop stops all of it, and the end is the end of all of it, not of the first
/// process alone.
pub async fn git_output(mut cmd: Command) -> io::Result<Output> {
    cmd.kill_on_drop(true);
    finished(cmd).await
}

#[cfg(not(windows))]
async fn finished(mut cmd: Command) -> io::Result<Output> {
    cmd.output().await
}

#[cfg(windows)]
async fn finished(cmd: Command) -> io::Result<Output> {
    Box::into_pin(start(cmd)?.wait_with_output()).await
}

#[cfg(windows)]
fn start(mut cmd: Command) -> io::Result<Box<dyn process_wrap::tokio::ChildWrapper>> {
    use std::process::Stdio;

    use process_wrap::tokio::{CommandWrap, KillOnDrop};

    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut wrap = CommandWrap::from(cmd);
    super::process::own_console_and_job(&mut wrap);
    wrap.wrap(KillOnDrop);
    wrap.spawn()
}
