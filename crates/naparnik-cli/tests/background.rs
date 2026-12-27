//! End-to-end: commands of the line dialogue end with the program, and `exec` has no
//! background commands.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder, is_gone};
use serde_json::{Value, json};

const CONV: &str = "11111111-2222-3333-4444-555555555555";

/// Starts a process of its own, prints that one's id and waits.
const TREE: &str = if cfg!(windows) {
    "$p = Start-Process powershell -NoNewWindow -PassThru -ArgumentList \
     '-NoProfile','-Command','Start-Sleep 60'; $p.Id; Start-Sleep 60"
} else {
    "sleep 60 & echo $!; wait"
};

fn wait_gone(pid: u32) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if is_gone(pid).unwrap() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// The binary in directories of its own, commands without the sandbox: under bwrap the process ids
/// a command prints are not those seen from here.
fn naparnik(tmp: &tempfile::TempDir, server: &MockServer) -> Command {
    let dir = |name: &str| tmp.path().join(name);
    for name in ["project/.git", "home", "config"] {
        std::fs::create_dir_all(dir(name)).unwrap();
    }
    std::fs::write(dir("config/config.toml"), "[sandbox]\nmode = \"off\"\n").unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_naparnik"));
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("NAPARNIK_") {
            cmd.env_remove(&name);
        }
    }
    cmd.current_dir(dir("project"))
        .env("NAPARNIK_CONFIG_DIR", dir("config"))
        .env("NAPARNIK_DATA_DIR", dir("data"))
        .env("NAPARNIK_WORKMATE_HOME", dir("home"))
        .env("HOME", dir("home"))
        .env("NAPARNIK_API_KEY", "fake-key-background")
        .env("NAPARNIK_BASE_URL", server.url())
        // Keeps the proxy settings of this computer out.
        .env("HTTPS_PROXY", "")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn path(rest: &str) -> String {
    format!("/public/v1{rest}")
}

/// The answer to a message under `parent` (`None`: the user's first).
fn expect_message(server: &MockServer, parent: Option<&str>, answer: SseBuilder) {
    let role = if parent.is_some() { "tool" } else { "user" };
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{CONV}/messages")))
            .json_body_contains(json!({"parent_uuid": parent, "role": role}))
            .respond(MockResponse::sse_chunks(
                vec![answer.into_bytes()],
                Duration::ZERO,
            )),
    );
}

fn expect_budget(server: &MockServer) {
    let budget = json!({"limits": {"sliding_5h": null, "weekly": null}});
    server.expect_request(
        Expectation::get(&path("/budget")).respond(MockResponse::json(200, &budget)),
    );
}

fn expect_create(server: &MockServer) {
    server.expect_request(
        Expectation::post(&path("/conversations")).respond(MockResponse::json(
            200,
            &json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
        )),
    );
}

fn calls(sse: SseBuilder, assistant: &str, parent: &str, name: &str, args: &Value) -> SseBuilder {
    let args = args.to_string();
    let id = format!("c-{assistant}");
    let calls = [(id.as_str(), name, args.as_str())];
    sse.assistant_start(assistant, parent).assistant_final(
        assistant,
        parent,
        "",
        &calls,
        "tool_calls",
        None,
    )
}

/// The model starts [`TREE`] in the background, reads its first output and answers.
fn expect_turn(server: &MockServer) {
    expect_create(server);
    let args = json!({"command": TREE, "background": true});
    let sse = SseBuilder::new().user_echo("u1", None);
    let sse = calls(sse, "a1", "u1", "run_command", &args);
    expect_message(server, None, sse);
    let sse = SseBuilder::new().tool_message("t1", "a1", "c-a1", "run_command", "ok", None);
    let args = json!({"id": 1, "wait_sec": 30});
    let sse = calls(sse, "a2", "t1", "command_output", &args);
    expect_message(server, Some("a1"), sse);
    let sse = SseBuilder::new()
        .tool_message("t2", "a2", "c-a2", "command_output", "ok", None)
        .assistant_start("a3", "t2")
        .assistant_final("a3", "t2", "Запущено.", &[], "stop", None);
    expect_message(server, Some("a2"), sse);
    expect_budget(server);
}

/// The results the program sent for the calls of the message `parent`.
fn result_for(server: &MockServer, parent: &str) -> Option<String> {
    let received = server.received();
    let messages = received.iter().filter(|r| r.path.ends_with("/messages"));
    let message = messages
        .map(|r| r.json())
        .find(|m| m["parent_uuid"] == parent)?;
    message["content"][0]["content"].as_str().map(str::to_owned)
}

/// The process id in the output the model has read.
fn pid(server: &MockServer) -> u32 {
    let start = Instant::now();
    loop {
        if let Some(text) = result_for(server, "a2") {
            let pid = text.lines().find_map(|line| line.trim().parse().ok());
            assert!(text.starts_with("still running\n"), "{text}");
            return pid.expect("a process id");
        }
        assert!(start.elapsed() < Duration::from_secs(60), "no output read");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_end_of_the_dialogue_ends_a_background_command() {
    let tmp = tempfile::tempdir().unwrap();
    let server = MockServer::start();
    expect_turn(&server);
    let mut child = naparnik(&tmp, &server)
        .args(["--no-tui", "--yolo"])
        .spawn()
        .unwrap();
    // The first answer is to the question about the project's trust.
    let input = "n\nзапусти\n/ps\n/ps stop 9\n";
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    server.verify();
    assert_eq!(
        result_for(&server, "a1").as_deref(),
        Some("running in the background, id 1")
    );
    assert!(
        stdout.contains("Фоновые команды:\n  1  работает, "),
        "{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("Фоновая команда 9 не работает (/ps - список)."),
        "{stdout}"
    );
    let pid = pid(&server);
    assert!(wait_gone(pid), "{pid} survived");
}

#[cfg(unix)]
fn hosted_ci() -> bool {
    std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
        && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
}

/// Only the unreaped child we started. A PID from command output is for observation only.
#[cfg(unix)]
fn terminate(child: &mut std::process::Child, signal: &str, code: i32) -> std::io::Result<()> {
    assert!(hosted_ci());
    assert!(child.try_wait()?.is_none());
    let pid = child.id();
    assert!(pid > 1);
    let sent = Command::new("/bin/kill")
        .args([signal, &pid.to_string()])
        .status()?;
    assert!(sent.success());
    let start = Instant::now();
    while child.try_wait()?.is_none() {
        if start.elapsed() >= Duration::from_secs(10) {
            child.kill()?;
            child.wait()?;
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(child.wait()?.code(), Some(code), "{signal}");
    Ok(())
}

/// The terminal window is closed, or somebody ends the program.
#[cfg(unix)]
#[test]
fn a_signal_ends_a_background_command() {
    if !hosted_ci() {
        return;
    }
    for (signal, code) in [("-TERM", 143), ("-HUP", 129)] {
        let tmp = tempfile::tempdir().unwrap();
        let server = MockServer::start();
        expect_turn(&server);
        let mut child = naparnik(&tmp, &server)
            .args(["--no-tui", "--yolo"])
            .spawn()
            .unwrap();
        // Kept open: the dialogue waits for the next line.
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all("n\nзапусти\n".as_bytes()).unwrap();
        let pid = pid(&server);
        assert!(!is_gone(pid).unwrap());
        terminate(&mut child, signal, code).unwrap();
        assert!(wait_gone(pid), "{pid} survived {signal}");
        drop(stdin);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_signal_ends_foreground_commands_of_the_user_and_the_model() {
    if !hosted_ci() {
        return;
    }
    let command = "echo $$ > pid; sleep 60";
    for (signal, code) in [("-TERM", 143), ("-HUP", 129)] {
        for user in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let server = MockServer::start();
            let input = if user {
                format!("!{command}\n")
            } else {
                expect_create(&server);
                let args = json!({"command": command});
                let sse = SseBuilder::new().user_echo("u1", None);
                expect_message(&server, None, calls(sse, "a1", "u1", "run_command", &args));
                let closed = SseBuilder::new().tool_message(
                    "t1",
                    "a1",
                    "c-a1",
                    "run_command",
                    "rejected",
                    None,
                );
                expect_message(&server, Some("a1"), closed);
                "запусти\n".to_owned()
            };
            let mut child = naparnik(&tmp, &server)
                .args(["--no-tui", "--trust-project", "--yolo"])
                .spawn()
                .unwrap();
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(input.as_bytes()).unwrap();
            if user {
                // EOF immediately after the interrupted turn must not replace the signal code.
                drop(stdin);
            }
            let pid = naparnik_testkit::running_pid(&tmp.path().join("project/pid"))
                .await
                .unwrap();
            terminate(&mut child, signal, code).unwrap();
            assert!(wait_gone(pid), "{pid} survived {signal}");
            server.verify();
        }
    }
}

/// Leave the agent in the middle of its reply. Its DELETE starts only after shutdown
/// and takes longer than the main engine's closing request.
#[cfg(unix)]
#[test]
fn termination_waits_for_agent_cleanup() -> std::io::Result<()> {
    if !hosted_ci() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let server = MockServer::start();
    expect_create(&server);
    let args = json!({"title": "Поиск", "task": "Найди файл", "role": "research"});
    let sse = SseBuilder::new().user_echo("u1", None);
    expect_message(&server, None, calls(sse, "a1", "u1", "run_agent", &args));
    expect_budget(&server);
    let id = "00000000-0000-4000-8000-000000000002";
    let agent = path(&format!("/conversations/{id}"));
    let created = json!({"uuid": id, "create_time": "2026-10-01T00:00:00+00:00"});
    server.expect_request(
        Expectation::post(&path("/conversations")).respond(MockResponse::json(200, &created)),
    );
    let messages = format!("{agent}/messages");
    let held = MockResponse::sse_paused(Vec::new(), Default::default(), Vec::new());
    server.expect_request(Expectation::post(&messages).respond(held));
    let delay = Duration::from_millis(800);
    server.expect_any_order(
        Expectation::delete(&agent).respond(MockResponse::empty(204).delay(delay)),
    );
    let closed = SseBuilder::new().tool_message("t1", "a1", "c-a1", "run_agent", "rejected", None);
    expect_message(&server, Some("a1"), closed);

    let mut child = naparnik(&tmp, &server)
        .args(["--no-tui", "--trust-project", "--mode", "ask"])
        .spawn()?;
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"search\ny\n")?;
    let start = Instant::now();
    while !server.received().iter().any(|r| r.path == messages) {
        assert!(child.try_wait()?.is_none());
        if start.elapsed() >= Duration::from_secs(30) {
            child.kill()?;
            child.wait()?;
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let stop = Instant::now();
    terminate(&mut child, "-TERM", 143)?;
    assert!(stop.elapsed() >= delay);
    server.verify();
    Ok(())
}

#[test]
fn exec_neither_offers_nor_starts_background_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    let args = json!({"command": "echo x > made", "background": true});
    let sse = SseBuilder::new().user_echo("u1", None);
    expect_message(&server, None, calls(sse, "a1", "u1", "run_command", &args));
    let sse = SseBuilder::new()
        .tool_message("t1", "a1", "c-a1", "run_command", "error", None)
        .assistant_start("a2", "t1")
        .assistant_final("a2", "t1", "Нельзя.", &[], "stop", None);
    expect_message(&server, Some("a1"), sse);
    expect_budget(&server);
    let out = naparnik(&tmp, &server)
        .args(["exec", "--mode", "full-auto", "запусти"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    server.verify();
    let refused = result_for(&server, "a1").unwrap();
    assert!(refused.contains("not available here"), "{refused}");
    assert!(!tmp.path().join("project/made").exists());
    let received = server.received();
    let first = received.iter().find(|r| r.path.ends_with("/messages"));
    let tools = first.unwrap().json()["tools"].to_string();
    // The parameter; the description of `command_output` has the word.
    for absent in ["\"background\"", "command_stop"] {
        assert!(!tools.contains(absent), "{tools}");
    }
}
