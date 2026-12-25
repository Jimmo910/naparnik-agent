//! Windows: the git of `/diff`, and what it starts, leaves the console of the program as it was.
#![cfg(windows)]

use std::fs;
use std::path::Path;
use std::process::Command;

use naparnik_core::sandbox::CommandSandbox;

use super::{Show, diff_command, diff_text, resolve_git};

#[test]
fn a_filter_of_the_user_leaves_the_console_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let test = "commands::diff::console_tests::a_diff_in_this_console";
    naparnik_testkit::check_console_is_left_alone(dir.path(), test).unwrap();
}

fn git(cwd: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The clean filter of the user's global config, which `/diff` keeps (as that of git-lfs), changes
/// the code page of its console and writes down the page it has got.
#[tokio::test]
#[ignore = "run by a_filter_of_the_user_leaves_the_console_as_it_was in a console of its own"]
async fn a_diff_in_this_console() {
    const CONFIG: &str = "[filter \"page\"]\n\
        \tclean = \"powershell.exe -NoProfile -NonInteractive -Command \
        '[Console]::OutputEncoding = [Text.Encoding]::UTF8' </dev/null >/dev/null 2>&1; \
        powershell.exe -NoProfile -NonInteractive -Command \
        '[Console]::OutputEncoding.CodePage' </dev/null >page.txt 2>&1; cat\"\n";
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("proj");
    fs::create_dir(&project).unwrap();
    git(&project, &["init", "-q"]);
    fs::write(project.join("a.txt"), "one\n").unwrap();
    git(&project, &["add", "a.txt"]);
    git(&project, &["commit", "-qm", "first"]);
    let global = tmp.path().join("global");
    fs::write(&global, CONFIG).unwrap();
    fs::write(project.join(".gitattributes"), "a.txt filter=page\n").unwrap();
    fs::write(project.join("a.txt"), "one\ntwo, longer\n").unwrap();

    let path = std::env::var_os("PATH");
    let program = resolve_git(path.as_deref(), &project, &project, &[]).unwrap();
    let off = CommandSandbox::off();
    let mut cmd = diff_command(&program, &project, &off, Show::Stat)
        .await
        .unwrap();
    let out = cmd
        .env("GIT_CONFIG_GLOBAL", &global)
        .output()
        .await
        .unwrap();
    let shown = diff_text(&out);
    assert!(out.status.success(), "{shown}");
    assert!(shown.contains("a.txt"), "{shown}");
    // The change was made, in the console of git.
    let page = fs::read(project.join("page.txt")).unwrap();
    let page = String::from_utf8_lossy(&page);
    assert!(page.contains("65001"), "{page}");
}
