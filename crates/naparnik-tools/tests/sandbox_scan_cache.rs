//! The project secrets scan of the bwrap backend is made once and reused by the next
//! commands; the program's own edit (`write_file`) and a command approved to run without the
//! sandbox make the next sandboxed command scan again. Runs on every Unix: the backend's `bwrap`
//! is a path that does not exist, so each command fails to start, after it was wrapped (and the
//! scan counted).
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;

use naparnik_core::config::SandboxMode;
use naparnik_core::permissions::SECRET_NAMES;
use naparnik_core::sandbox::bwrap::BwrapBackend;
use naparnik_core::sandbox::{
    CommandSandbox, ProbeOutput, ProbeRunner, SandboxPolicy, SecretsCache,
};
use naparnik_core::tool::{Tool, ToolContext, ToolOutcome};
use naparnik_tools::RunCommand;
use naparnik_tools::fs::WriteFile;
use serde_json::json;

/// Every probe passes (no `bwrap` is started).
struct ProbeOk;

impl ProbeRunner for ProbeOk {
    fn run(&self, _argv: &[String]) -> std::io::Result<ProbeOutput> {
        Ok(ProbeOutput {
            success: true,
            status: "exit status: 0".to_owned(),
            stderr: String::new(),
        })
    }
}

#[tokio::test]
async fn edits_and_unsandboxed_commands_invalidate_the_secrets_scan() {
    let tmp = tempfile::tempdir().unwrap();
    let project = std::fs::canonicalize(tmp.path()).unwrap();
    std::fs::write(project.join(".env"), "s").unwrap();
    let data = tempfile::tempdir().unwrap();
    let policy = SandboxPolicy {
        project_root: project.clone(),
        data_dir: data.path().to_path_buf(),
        secret_names: SECRET_NAMES,
        write_roots: vec![project.clone()],
        ..SandboxPolicy::default()
    };
    let cache = Arc::new(SecretsCache::default());
    let backend = BwrapBackend::with_program(Some(PathBuf::from("/nonexistent/naparnik/bwrap")))
        .with_secrets_cache(Arc::clone(&cache));
    let mut ctx = ToolContext::new(project.clone(), project.clone());
    ctx.sandbox = Arc::new(CommandSandbox::new(
        SandboxMode::Required,
        policy,
        Arc::new(backend),
        &ProbeOk,
    ));
    assert!(ctx.sandbox.is_active(), "{}", ctx.sandbox.status_line());
    let command = json!({"command": "true", "timeout_sec": 5});

    RunCommand.run(command.clone(), &ctx).await;
    RunCommand.run(command.clone(), &ctx).await;
    assert_eq!(cache.scans(), 1, "the second command scanned again");

    let out = WriteFile
        .run(json!({"path": "notes.txt", "content": "x\n"}), &ctx)
        .await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    RunCommand.run(command.clone(), &ctx).await;
    assert_eq!(cache.scans(), 2, "an edit did not invalidate the scan");
    RunCommand.run(command.clone(), &ctx).await;
    assert_eq!(cache.scans(), 2);

    ctx.unsandboxed = true;
    let out = RunCommand.run(command.clone(), &ctx).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    ctx.unsandboxed = false;
    RunCommand.run(command.clone(), &ctx).await;
    assert_eq!(
        cache.scans(),
        3,
        "a command without the sandbox did not invalidate the scan"
    );
}
