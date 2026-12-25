//! Windows: the git of `/diff`, and what it starts, leaves the console of the program as it was, and
//! nothing of it runs on after an interrupted `/diff`.
#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use naparnik_core::sandbox::CommandSandbox;
use naparnik_testkit::{running_pid, wait_until_gone};

use super::tests::git;
use super::{Show, diff_command, diff_text, output_within, resolve_git};

/// Longer than any wait of these tests.
const LIMIT: Duration = Duration::from_secs(120);

/// A project in `tmp` with a changed file, and its `/diff stat` when the global config of the user
/// has the clean filter `clean` for that file: `/diff` keeps such a filter (as that of git-lfs).
async fn diff_with_filter(tmp: &Path, clean: &str) -> (PathBuf, tokio::process::Command) {
    let project = tmp.join("proj");
    fs::create_dir(&project).unwrap();
    git(&project, &["init", "-q"]);
    fs::write(project.join("a.txt"), "one\n").unwrap();
    git(&project, &["add", "a.txt"]);
    git(&project, &["commit", "-qm", "first"]);
    let global = tmp.join("global");
    let config = format!("[filter \"own\"]\n\tclean = \"{clean}\"\n");
    fs::write(&global, config).unwrap();
    fs::write(project.join(".gitattributes"), "a.txt filter=own\n").unwrap();
    fs::write(project.join("a.txt"), "one\ntwo, longer\n").unwrap();

    let path = std::env::var_os("PATH");
    let program = resolve_git(path.as_deref(), &project, &project, &[]).unwrap();
    let off = CommandSandbox::off();
    let mut cmd = diff_command(&program, &project, &off, Show::Stat)
        .await
        .unwrap();
    cmd.env("GIT_CONFIG_GLOBAL", &global);
    (project, cmd)
}

#[test]
fn a_filter_of_the_user_leaves_the_console_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let test = "commands::diff::console_tests::a_diff_in_this_console";
    naparnik_testkit::check_console_is_left_alone(dir.path(), test).unwrap();
}

/// The filter changes the code page of its console and writes down the page it has got.
#[tokio::test]
#[ignore = "run by a_filter_of_the_user_leaves_the_console_as_it_was in a console of its own"]
async fn a_diff_in_this_console() {
    const CLEAN: &str = "powershell.exe -NoProfile -NonInteractive -Command \
        '[Console]::OutputEncoding = [Text.Encoding]::UTF8' </dev/null >/dev/null 2>&1; \
        powershell.exe -NoProfile -NonInteractive -Command \
        '[Console]::OutputEncoding.CodePage' </dev/null >page.txt 2>&1; cat";
    let tmp = tempfile::tempdir().unwrap();
    let (project, cmd) = diff_with_filter(tmp.path(), CLEAN).await;
    let out = output_within(cmd, LIMIT).await.unwrap().unwrap();
    let shown = diff_text(&out);
    assert!(out.status.success(), "{shown}");
    assert!(shown.contains("a.txt"), "{shown}");
    // The change was made, in the console of git.
    let page = fs::read(project.join("page.txt")).unwrap();
    let page = String::from_utf8_lossy(&page);
    assert!(page.contains("65001"), "{page}");
}

/// The filter is a child of the real git, which `git.exe` of `PATH` may only start. The future is
/// dropped, as Ctrl+C in the line dialogue and the time limit do.
#[tokio::test]
async fn an_interrupted_diff_leaves_nothing_of_it_running() {
    // It ends by itself after a minute, also when the test fails.
    const CLEAN: &str = "powershell.exe -NoProfile -NonInteractive -Command \
        '[Console]::Out.WriteLine($PID); [Console]::Out.Flush(); Start-Sleep 60' \
        </dev/null >pid.txt 2>&1; cat";
    let tmp = tempfile::tempdir().unwrap();
    let (project, cmd) = diff_with_filter(tmp.path(), CLEAN).await;
    let file = project.join("pid.txt");
    let pid = tokio::select! {
        ended = output_within(cmd, LIMIT) => panic!("not interrupted: {ended:?}"),
        pid = running_pid(&file) => pid.unwrap(),
    };
    wait_until_gone(pid).await.unwrap();
}
