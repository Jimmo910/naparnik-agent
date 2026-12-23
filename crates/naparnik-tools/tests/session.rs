//! Commands (`run_command`) and checks after edits start in a new session, without
//! naparnik's controlling terminal. The outer tests re-run this test binary under `script`, which
//! gives it a pseudo-terminal as its controlling terminal; the inner (ignored) tests then check
//! what their children can reach. Unix only.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use naparnik_core::config::{Check, CheckOrigin};
use naparnik_core::tool::{Tool, ToolContext, ToolOutcome, ToolRegistry};
use naparnik_tools::{Checks, RunCommand};
use serde_json::json;

/// Prints `OPEN` or `NONE` after `label` for an attempt to open the controlling terminal.
fn tty_probe(label: &str) -> String {
    format!(
        "if (exec 3<>/dev/tty) 2>/dev/null; then echo '{label} OPEN'; else echo '{label} NONE'; fi"
    )
}

/// `true`: this process has a controlling terminal (the outer test's `script` worked).
fn has_terminal() -> bool {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .is_ok()
}

/// Runs the ignored test `inner` of this binary under `script` (a pseudo-terminal) and returns
/// what it printed; `None` (with a visible skip line) when there is no `script` here.
fn under_terminal(inner: &str) -> Option<String> {
    let exe = std::env::current_exe().unwrap();
    let args = [
        "--exact",
        inner,
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ];
    let mut cmd = Command::new("script");
    if cfg!(target_os = "macos") {
        cmd.args(["-q", "/dev/null"]).arg(&exe).args(args);
    } else {
        // util-linux: the command is one shell string.
        let quote = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
        let mut line = quote(&exe.to_string_lossy());
        for arg in args {
            line.push(' ');
            line.push_str(&quote(arg));
        }
        cmd.args(["-q", "-e", "-c", &line, "/dev/null"]);
    }
    let mut child = match cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "skipped: no script ({inner}: {e})");
            return None;
        }
    };
    // Kept open until the end: `script` must not see the end of its input.
    let stdin = child.stdin.take();
    let out = child.wait_with_output().unwrap();
    drop(stdin);
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Some(text)
}

/// The inner test's own lines must show it really had a terminal and passed.
fn assert_inner_passed(output: &str) {
    assert!(output.contains("inner: has a terminal"), "{output}");
    assert!(output.contains("1 passed"), "{output}");
}

#[test]
fn run_command_children_have_no_terminal() {
    if let Some(output) = under_terminal("run_command_children_inner") {
        assert_inner_passed(&output);
        assert!(output.contains("inner: plain checked"), "{output}");
        if cfg!(target_os = "macos") {
            assert!(output.contains("inner: seatbelt checked"), "{output}");
        }
    }
}

#[test]
fn check_children_have_no_terminal() {
    if let Some(output) = under_terminal("check_children_inner") {
        assert_inner_passed(&output);
    }
}

fn wait_for_file(path: &Path) -> String {
    let start = Instant::now();
    loop {
        if let Ok(text) = fs::read_to_string(path)
            && text.ends_with('\n')
        {
            return text;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "no {path:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The command cannot open `/dev/tty`; neither can a background child that moved itself into a
/// process group of its own (the group kill does not reach it: it is stopped here by its PID).
/// On macOS also under the Seatbelt sandbox.
#[tokio::test]
#[ignore = "run under a terminal by run_command_children_have_no_terminal"]
async fn run_command_children_inner() {
    assert!(has_terminal(), "the test has no terminal: nothing to check");
    println!("inner: has a terminal");
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let plain = ToolContext::new(root.clone(), root.clone());
    let mut contexts = vec![("plain", plain)];
    if let Some(ctx) = seatbelt_ctx(&root) {
        contexts.push(("seatbelt", ctx));
    }
    for (name, ctx) in contexts {
        let bg_file = root.join(format!("bg-{name}.txt"));
        let background = format!(
            "perl -e 'setpgrp(0, 0); \
             my $tty = open(my $t, \"+<\", \"/dev/tty\") ? \"OPEN\" : \"NONE\"; \
             my $own = getpgrp() == $$ ? \"own-group\" : \"same-group\"; \
             print \"$$ $own $tty\\n\"; close(STDOUT); sleep 30' > '{}' 2>/dev/null &",
            bg_file.display()
        );
        let command = format!("{}; {background}", tty_probe("command"));
        let out = RunCommand.run(json!({"command": command}), &ctx).await;
        assert_eq!(out.status, ToolOutcome::Ok, "{name}: {}", out.text);
        assert_eq!(out.text, "exit code: 0\ncommand NONE\n", "{name}");
        let bg = wait_for_file(&bg_file);
        let fields: Vec<&str> = bg.split_whitespace().collect();
        // Our own grandchild, stopped by its PID before the checks can fail.
        let _ = Command::new("kill").arg(fields[0]).status();
        assert_eq!(fields[1..], ["own-group", "NONE"], "{name}: {bg}");
        println!("inner: {name} checked");
    }
}

/// A context with the real Seatbelt sandbox (`required`) for a project at `root` (macOS).
#[cfg(target_os = "macos")]
fn seatbelt_ctx(root: &Path) -> Option<ToolContext> {
    use naparnik_core::config::{Dirs, SandboxMode, SandboxSettings};
    use naparnik_core::sandbox::seatbelt::SeatbeltBackend;
    use naparnik_core::sandbox::{CommandSandbox, PolicyInputs, SandboxPolicy};
    let home = root.join("home");
    let temp = root.join("tmp");
    fs::create_dir_all(&temp).unwrap();
    let dirs = Dirs::from_bases(&home.join(".config"), &home.join(".local/share"));
    let policy = SandboxPolicy::build(PolicyInputs {
        project_root: root,
        home: Some(&home),
        dirs: &dirs,
        protected_files: &[],
        temp_dir: &temp,
        settings: &SandboxSettings::default(),
    });
    let mut ctx = ToolContext::new(root.to_path_buf(), root.to_path_buf());
    ctx.sandbox = Arc::new(CommandSandbox::new(
        SandboxMode::Required,
        policy,
        Arc::new(SeatbeltBackend::default()),
        &naparnik_tools::command::SystemProbeRunner,
    ));
    assert!(ctx.sandbox.is_active(), "{}", ctx.sandbox.status_line());
    Some(ctx)
}

#[cfg(not(target_os = "macos"))]
fn seatbelt_ctx(_root: &Path) -> Option<ToolContext> {
    None
}

/// A check after an edit cannot open `/dev/tty` either.
#[tokio::test]
#[ignore = "run under a terminal by check_children_have_no_terminal"]
async fn check_children_inner() {
    assert!(has_terminal(), "the test has no terminal: nothing to check");
    println!("inner: has a terminal");
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let check = Check {
        glob: "**/*.bsl".to_owned(),
        command: ["sh", "-c", &tty_probe("check")]
            .map(str::to_owned)
            .to_vec(),
        timeout_sec: 30,
        max_output: 4000,
        origin: CheckOrigin::User,
    };
    let mut tools = ToolRegistry::new();
    let checks = Arc::new(Checks::new(&[check], false).unwrap());
    let outputs = Default::default();
    naparnik_tools::register_all_with_checks(&mut tools, Some(checks), &outputs).unwrap();
    let ctx = ToolContext::new(root.clone(), root.clone());
    let out = tools
        .get("write_file")
        .unwrap()
        .run(json!({"path": "a.bsl", "content": "x"}), &ctx)
        .await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    assert!(out.text.ends_with("check NONE\n"), "{}", out.text);
}
