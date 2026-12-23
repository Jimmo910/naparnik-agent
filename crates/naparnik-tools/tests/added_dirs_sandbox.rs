//! The sandbox of this OS with a directory added to the project.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;
use std::sync::Arc;

use naparnik_core::config::{Dirs, SandboxMode, SandboxSettings};
use naparnik_core::sandbox::{PolicyInputs, SandboxPolicy};
use naparnik_core::tool::{Tool, ToolContext};
use naparnik_tools::RunCommand;
use serde_json::json;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// Where the sandbox works: commands write to an added directory from then on, but not to its
/// settings, and do not read its secrets.
#[tokio::test]
async fn the_sandbox_opens_an_added_directory() {
    // Outside the host's `/tmp`: the sandbox of Linux has its own.
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let (project, lib) = (base.join("proj"), base.join("lib"));
    fs::create_dir_all(&project).unwrap();
    write(&lib.join(".env"), "SECRET-4711");
    write(&lib.join(".naparnik/config.toml"), "x");
    fs::create_dir_all(base.join("tmp")).unwrap();
    let home = base.join("home");
    let dirs = Dirs::from_bases(&home.join(".config"), &home.join(".local/share"));
    fs::create_dir_all(&dirs.data).unwrap();
    let policy = SandboxPolicy::build(PolicyInputs {
        project_root: &project,
        home: Some(&home),
        dirs: &dirs,
        protected_files: &[],
        temp_dir: &base.join("tmp"),
        settings: &SandboxSettings::default(),
    });
    let sandbox = naparnik_tools::command::command_sandbox(SandboxMode::Auto, policy);
    if !sandbox.is_active() {
        assert!(
            std::env::var_os("NAPARNIK_REQUIRE_SANDBOX_TESTS").is_none(),
            "{}",
            sandbox.status_line()
        );
        return;
    }
    let mut ctx = ToolContext::new(project.clone(), project);
    ctx.sandbox = Arc::new(sandbox);
    let run = |command: &str| {
        let (args, ctx) = (json!({"command": command, "timeout_sec": 10}), ctx.clone());
        async move { RunCommand.run(args, &ctx).await.text }
    };
    run("echo x > ../lib/made.txt").await;
    assert!(!lib.join("made.txt").exists(), "closed before");
    ctx.sandbox.add_root(&lib, Some(&home)).unwrap();
    let out = run("echo x > ../lib/made.txt").await;
    assert!(lib.join("made.txt").exists(), "{out}");
    let out = run("cat ../lib/.env").await;
    assert!(!out.contains("SECRET-4711"), "{out}");
    run("echo changed > ../lib/.naparnik/config.toml").await;
    let settings = fs::read_to_string(lib.join(".naparnik/config.toml")).unwrap();
    assert_eq!(settings, "x");
}
