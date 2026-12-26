//! The Git the program starts itself (`/diff`, the copies of the repository), run to its end.

use std::io;
use std::process::Output;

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
/// On Windows it has a console of its own: what Git starts cannot change the one of the program.
/// Ctrl+C of the terminal does not reach it there, and `git.exe` may only start the real one, so it
/// runs in a job: a drop stops all of it, and the end is the end of all of it, not of the first
/// process alone.
pub async fn git_output(mut cmd: Command) -> io::Result<Output> {
    // Ctrl+C interrupts the turn, leaving an in-flight patch and its checks to finish.
    #[cfg(unix)]
    cmd.process_group(0);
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
