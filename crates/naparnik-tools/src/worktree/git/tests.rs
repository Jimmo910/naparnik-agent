//! Windows: how Git is started. A script stands for `git.exe`: it ignores the arguments, and what
//! it starts is a child of the started process, as the real Git is under the `git.exe` of `cmd`.
#![cfg(windows)]

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use super::*;

/// [`Git`] in `dir` with the batch file `script` for its program.
fn scripted<'a>(dir: &Path, script: &str, cancel: &'a CancellationToken) -> Git<'a> {
    let program = dir.join("git.cmd");
    fs::write(&program, script).unwrap();
    Git {
        root: dir.to_owned(),
        index: None,
        timeout: Duration::from_secs(60),
        program,
        settings: None,
        cancel,
    }
}

#[test]
fn git_leaves_the_console_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let test = "worktree::git::tests::git_in_this_console";
    naparnik_testkit::check_console_is_left_alone(dir.path(), test).unwrap();
}

/// The program changes the code page of its console and writes down the page it has got.
#[tokio::test]
#[ignore = "run by git_leaves_the_console_as_it_was in a console of its own"]
async fn git_in_this_console() {
    const SCRIPT: &str = "@echo off\r\n\
        powershell.exe -NoProfile -NonInteractive -Command \
        \"[Console]::OutputEncoding = [Text.Encoding]::UTF8\" <nul >nul\r\n\
        powershell.exe -NoProfile -NonInteractive -Command \
        \"[Console]::OutputEncoding.CodePage\" <nul >page.txt 2>&1\r\n";
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let git = scripted(dir.path(), SCRIPT, &cancel);
    git.run(&["status"]).await.unwrap();
    // The change was made, in the console of the program that stands for Git.
    let page = fs::read(dir.path().join("page.txt")).unwrap();
    let page = String::from_utf8_lossy(&page);
    assert!(page.contains("65001"), "{page}");
}

/// Whether the process `pid` is gone.
fn gone(pid: u32) -> bool {
    let look = format!("if (Get-Process -Id {pid} -ErrorAction SilentlyContinue) {{ exit 1 }}");
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &look])
        .status()
        .unwrap()
        .success()
}

/// The number on a finished line of the file at `path`, waited for.
async fn written_pid(path: &Path) -> u32 {
    let start = Instant::now();
    loop {
        let text = fs::read_to_string(path).unwrap_or_default();
        if let Some(Ok(pid)) = text.strip_suffix('\n').map(|line| line.trim().parse()) {
            return pid;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "no process id: {text:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_cancelled_git_leaves_nothing_of_it_running() {
    // It ends by itself after a minute, also when the test fails. The batch file writes the id to
    // the file, with what PowerShell says on a fault.
    const SCRIPT: &str = "@echo off\r\n\
        powershell.exe -NoProfile -NonInteractive -Command \
        \"[Console]::Out.WriteLine($PID); [Console]::Out.Flush(); Start-Sleep 60\" \
        <nul >pid.txt 2>&1\r\n";
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let git = scripted(dir.path(), SCRIPT, &cancel);
    let stop = async {
        let pid = written_pid(&dir.path().join("pid.txt")).await;
        assert!(!gone(pid), "{pid}");
        cancel.cancel();
        pid
    };
    let (result, pid) = tokio::join!(git.run(&["status"]), stop);
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    let start = Instant::now();
    while !gone(pid) {
        assert!(start.elapsed() < Duration::from_secs(10), "{pid} survived");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
