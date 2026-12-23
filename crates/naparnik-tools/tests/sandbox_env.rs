//! The environment of a sandboxed command (any Unix): the variables the sandbox policy hides are
//! not inherited, `[sandbox] env_pass` lets a named one through, a command without the sandbox
//! keeps them; the program's key variables are removed either way.
//!
//! A test cannot set variables of its own process (`set_var` is `unsafe`), so the test starts
//! its own binary again with the variables set and runs the check there.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use naparnik_core::config::SandboxMode;
use naparnik_core::sandbox::{
    Availability, CommandSandbox, ProbeRunner, SandboxBackend, SandboxError, SandboxPolicy,
};
use naparnik_core::tool::{Tool, ToolContext};
use naparnik_tools::RunCommand;
use naparnik_tools::command::SystemProbeRunner;
use serde_json::json;

/// Set in the re-started test binary.
const CHILD: &str = "NAPARNIK_SANDBOX_ENV_TEST_CHILD";
/// Printed by the child when its checks passed (so a filtered-out run does not pass).
const CHILD_OK: &str = "sandbox-env-child-ok";

/// The variables the child gets, besides [`CHILD`].
const VARS: &[(&str, &str)] = &[
    ("SSH_AUTH_SOCK", "/tmp/agent.sock"),
    ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1/bus"),
    ("DISPLAY", ":9"),
    ("XDG_RUNTIME_DIR", "/run/user/1"),
    ("GITHUB_TOKEN", "ghp-hidden"),
    ("SERVICE_TOKEN", "svc-hidden"),
    ("DB_PASSWORD", "pw-hidden"),
    ("AWS_SECRET_ACCESS_KEY", "aws-hidden"),
    ("PASSED_TOKEN", "passed-value"),
    ("NAPARNIK_API_KEY", "nk-hidden"),
    ("PLAIN_SETTING", "plain-value"),
];

/// Runs the test `name` of this binary again with [`VARS`] set; it must pass and say so.
fn rerun_with_vars(name: &str) {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .envs(VARS.iter().copied())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{text}");
    assert!(text.contains(CHILD_OK), "the child did not run: {text}");
}

/// The command as it is (a stand-in for a real backend: the environment handling is the
/// program's, the same for every backend).
#[derive(Debug)]
struct AsIs;

impl SandboxBackend for AsIs {
    fn name(&self) -> &'static str {
        "as-is"
    }

    fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
        Availability::Available
    }

    fn wrap(&self, _policy: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError> {
        Ok(argv.to_vec())
    }
}

async fn env_of(mode: SandboxMode) -> String {
    let dir = tempfile::tempdir().unwrap();
    let policy = SandboxPolicy {
        env_pass: vec!["PASSED_TOKEN".to_owned()],
        ..SandboxPolicy::default()
    };
    let mut ctx = ToolContext::new(dir.path().to_path_buf(), dir.path().to_path_buf());
    ctx.sandbox = Arc::new(CommandSandbox::new(
        mode,
        policy,
        Arc::new(AsIs),
        &SystemProbeRunner,
    ));
    let names: Vec<&str> = VARS.iter().map(|(name, _)| *name).collect();
    // Only these lines: the whole environment could exceed the output cap.
    let command = format!("env | grep -E '^({})='", names.join("|"));
    let out = RunCommand
        .run(json!({"command": command, "timeout_sec": 10}), &ctx)
        .await;
    assert!(out.text.contains("exit code: 0"), "{}", out.text);
    out.text
}

#[tokio::test]
async fn hidden_variables_do_not_reach_a_sandboxed_command() {
    if std::env::var_os(CHILD).is_none() {
        rerun_with_vars("hidden_variables_do_not_reach_a_sandboxed_command");
        return;
    }
    let sandboxed = env_of(SandboxMode::Auto).await;
    for (name, value) in VARS {
        let present = sandboxed.contains(&format!("{name}={value}"));
        let expected = matches!(*name, "PASSED_TOKEN" | "PLAIN_SETTING");
        assert_eq!(present, expected, "{name} under the sandbox: {sandboxed}");
    }
    let plain = env_of(SandboxMode::Off).await;
    for (name, value) in VARS {
        let present = plain.contains(&format!("{name}={value}"));
        assert_eq!(
            present,
            *name != "NAPARNIK_API_KEY",
            "{name} without it: {plain}"
        );
    }
    println!("{CHILD_OK}");
}

/// On Linux, under the real sandbox (bwrap: its own PID namespace) a command cannot read
/// the environment of the program that started it (here this test process, which has the key
/// variable in its environment): `/proc/1/environ` and `/proc/$PPID/environ` there are the
/// sandbox's own, without the key, while the program's own `/proc/self/environ` has it. On macOS
/// a sandboxed command can read its parent's environment (`KERN_PROCARGS2`, the experiment in
/// the round-3 notes; README "Известные пробелы"), so this is Linux only.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_environment_of_the_program_is_not_readable_in_the_sandbox() {
    use naparnik_core::config::{Dirs, SandboxSettings};
    use naparnik_core::sandbox::PolicyInputs;
    let name = "the_environment_of_the_program_is_not_readable_in_the_sandbox";
    if std::env::var_os(CHILD).is_none() {
        rerun_with_vars(name);
        return;
    }
    let own = std::fs::read("/proc/self/environ").unwrap();
    assert!(String::from_utf8_lossy(&own).contains("NAPARNIK_API_KEY=nk-hidden"));
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let (project, home, temp) = (base.join("proj"), base.join("home"), base.join("tmp"));
    for dir in [&project, &home, &temp] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let dirs = Dirs::from_bases(&home.join(".config"), &home.join(".local/share"));
    naparnik_core::sandbox::create_program_dirs(&dirs).unwrap();
    let policy = SandboxPolicy::build(PolicyInputs {
        project_root: &project,
        home: Some(&home),
        dirs: &dirs,
        protected_files: &[],
        temp_dir: &temp,
        settings: &SandboxSettings::default(),
    });
    let sandbox = naparnik_tools::command::command_sandbox(SandboxMode::Required, policy);
    if !sandbox.is_active() {
        let required = std::env::var_os("NAPARNIK_REQUIRE_SANDBOX_TESTS").is_some_and(|v| v == "1");
        assert!(!required, "{name}: {}", sandbox.status_line());
        println!("skipped: no sandbox ({name}: {})", sandbox.status_line());
        println!("{CHILD_OK}");
        return;
    }
    let mut ctx = ToolContext::new(project.clone(), project);
    ctx.sandbox = Arc::new(sandbox);
    let command = "cat /proc/1/environ /proc/$PPID/environ | tr '\\0' '\\n' | \
                   grep -E '^(NAPARNIK_API_KEY|PLAIN_SETTING)='";
    let out = RunCommand
        .run(json!({"command": command, "timeout_sec": 10}), &ctx)
        .await;
    assert!(
        out.text.contains("PLAIN_SETTING=plain-value"),
        "{}",
        out.text
    );
    assert!(!out.text.contains("nk-hidden"), "{}", out.text);
    println!("{CHILD_OK}");
}
