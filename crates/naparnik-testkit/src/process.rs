//! Writing test scripts and checking whether a process still runs.

use std::path::Path;
use std::process::Command;
use std::time::Duration;
use std::{fs, io};

use tokio::task::spawn_blocking;
use tokio::time::{sleep, timeout};

const STEP: Duration = Duration::from_millis(50);

/// A child shell owns the write descriptor. Otherwise a concurrent fork in another test can
/// inherit it and make execution fail with "Text file busy".
#[cfg(unix)]
pub fn write_executable(path: &Path, content: &str) -> io::Result<()> {
    use std::io::Write as _;
    use std::process::Stdio;

    let mut child = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()?;
    let written = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("no stdin for sh"))?
        .write_all(content.as_bytes());
    let status = child.wait()?;
    written?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "writing {}: {status}",
            path.display()
        )));
    }
    Ok(())
}

/// Whether the process `pid` is gone.
#[cfg(windows)]
pub fn is_gone(pid: u32) -> io::Result<bool> {
    let look = format!("if (Get-Process -Id {pid} -ErrorAction SilentlyContinue) {{ exit 1 }}");
    let status = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &look])
        .status()?;
    Ok(status.success())
}

/// A zombie counts as gone even if nobody is left to reap it.
#[cfg(not(windows))]
pub fn is_gone(pid: u32) -> io::Result<bool> {
    let state = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()?;
    if state.stdout.is_empty() && !state.stderr.is_empty() {
        let reason = String::from_utf8_lossy(&state.stderr);
        return Err(io::Error::other(reason.into_owned()));
    }
    let state = String::from_utf8_lossy(&state.stdout);
    let state = state.trim();
    Ok(state.is_empty() || state.starts_with('Z'))
}

/// Waits until the process `pid` is gone.
pub async fn wait_until_gone(pid: u32) -> io::Result<()> {
    let gone = async {
        while !is_gone(pid)? {
            sleep(STEP).await;
        }
        Ok::<(), io::Error>(())
    };
    timeout(Duration::from_secs(10), gone)
        .await
        .unwrap_or_else(|_| Err(io::Error::other(format!("{pid} survived"))))
}

/// The id of a running process on a finished line of the file at `path`, waited for.
pub async fn running_pid(path: &Path) -> io::Result<u32> {
    let mut text = String::new();
    let written = async {
        loop {
            let file = path.to_owned();
            // Not there yet, or not to be read while it is written: once more.
            text = spawn_blocking(move || fs::read_to_string(file).unwrap_or_default()).await?;
            if let Some(Ok(pid)) = text.strip_suffix('\n').map(|line| line.trim().parse()) {
                return Ok::<u32, io::Error>(pid);
            }
            sleep(STEP).await;
        }
    };
    let pid = timeout(Duration::from_secs(30), written)
        .await
        .map_err(|_| io::Error::other(format!("no process id: {text:?}")))??;
    if is_gone(pid)? {
        return Err(io::Error::other(format!("{pid} has ended by itself")));
    }
    Ok(pid)
}
