//! A command leaves the console of the program as it was: the font and the code pages. And its Russian
//! output is right although its own console has the code page of the system.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;

use naparnik_core::config::{Check, CheckOrigin};
use naparnik_core::tool::{Tool, ToolContext, ToolOutcome, ToolRegistry};
use naparnik_testkit::check_console_is_left_alone;
use naparnik_tools::{Checks, RunCommand};
use serde_json::json;

#[test]
fn a_command_leaves_the_console_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    check_console_is_left_alone(dir.path(), "commands_in_this_console").unwrap();
}

/// The output of `command` run by `run_command`.
async fn output_of(dir: &Path, command: &str) -> String {
    let ctx = ToolContext::new(dir.to_path_buf(), dir.to_path_buf());
    let args = json!({"command": command, "timeout_sec": 60});
    let out = RunCommand.run(args, &ctx).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    out.text.replace("\r\n", "\n")
}

/// What `command` prints as a check after an edit: a program started without a shell.
async fn check_says(dir: &Path, command: &[&str]) -> String {
    let check = Check {
        glob: "**/*.bsl".to_owned(),
        command: command.iter().map(|&part| part.to_owned()).collect(),
        timeout_sec: 60,
        max_output: 4000,
        origin: CheckOrigin::User,
    };
    let checks = Arc::new(Checks::new(&[check], false).unwrap());
    let mut tools = ToolRegistry::new();
    let outputs = Default::default();
    naparnik_tools::register_all_with_checks(&mut tools, Some(checks), &outputs).unwrap();
    let ctx = ToolContext::new(dir.to_path_buf(), dir.to_path_buf());
    let args = json!({"path": "Module.bsl", "content": "x"});
    let out = tools.get("write_file").unwrap().run(args, &ctx).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    out.text
}

#[tokio::test]
#[ignore = "run by a_command_leaves_the_console_as_it_was in a console of its own"]
async fn commands_in_this_console() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    for command in ["echo привет", "cmd /c echo привет"] {
        let out = output_of(dir, command).await;
        assert!(out.starts_with("exit code: 0\n"), "{command}: {out}");
        assert!(out.contains("привет"), "{command}: {out}");
    }
    // Stdin is empty: nobody is waited for.
    let paused = output_of(dir, "cmd /c pause; echo after").await;
    assert!(paused.ends_with("after\n"), "{paused}");

    let utf8 = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; 'привет'";
    let said = check_says(dir, &["powershell", "-NoProfile", "-Command", utf8]).await;
    assert!(said.contains("привет"), "{said}");
    // The page of a Russian Windows, whatever the page of this one is.
    let oem = "chcp 866 >nul & echo привет";
    let dir = tempfile::tempdir().unwrap();
    let said = check_says(dir.path(), &["cmd", "/d", "/c", oem]).await;
    assert!(said.contains("привет"), "{said}");
}
