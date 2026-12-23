//! Git started by a command prints Russian paths as letters (all systems, a real git), whatever the
//! user's configuration file says, and the user's own `GIT_CONFIG_*` variables stay in force.
//!
//! A test cannot set variables of its own process (`set_var` is `unsafe`), so the test starts its own
//! binary again with the variables set.

use std::process::Command;

use naparnik_core::tool::{Tool, ToolContext};
use naparnik_tools::RunCommand;
use serde_json::json;

#[test]
fn git_prints_russian_paths_as_letters() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join(".gitconfig");
    std::fs::write(&config, "[core]\n\tquotePath = true\n").unwrap();
    let mut probe = Command::new(std::env::current_exe().unwrap());
    // Nothing of this machine's git: neither its variables nor its configuration files.
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if upper.starts_with("GIT_") {
            probe.env_remove(name);
        }
    }
    let out = probe
        .args(["--exact", "russian_path_probe", "--ignored", "--nocapture"])
        .env("HOME", home.path())
        .env("GIT_CONFIG_GLOBAL", &config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "naparnik.test")
        .env("GIT_CONFIG_VALUE_0", "set-by-the-user")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("1 passed"), "did not run: {stdout}");
}

#[tokio::test]
#[ignore = "run by git_prints_russian_paths_as_letters with git's variables in its environment"]
async fn russian_path_probe() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("Документы")).unwrap();
    std::fs::write(root.join("Документы").join("Заказ.bsl"), "x").unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    git(&["init", "-q"]);
    // Without the tool git prints codes here, so the letters below are its doing.
    let plain = git(&["status", "--porcelain", "-uall"]);
    assert!(plain.contains("\\320"), "{plain}");

    let ctx = ToolContext::new(root.to_path_buf(), root.to_path_buf());
    let command = "git status --porcelain -uall; git config --get naparnik.test";
    let out = RunCommand
        .run(json!({"command": command, "timeout_sec": 60}), &ctx)
        .await;
    assert!(out.text.contains("exit code: 0"), "{}", out.text);
    assert!(out.text.contains("?? Документы/Заказ.bsl"), "{}", out.text);
    assert!(out.text.contains("set-by-the-user"), "{}", out.text);
}
