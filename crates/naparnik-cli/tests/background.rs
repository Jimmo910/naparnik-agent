//! End-to-end: a background command of the line dialogue ends with the program, whichever way it
//! ends, and `exec` has none.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder};
use serde_json::{Value, json};

const CONV: &str = "11111111-2222-3333-4444-555555555555";

/// Starts a process of its own, prints that one's id and waits.
const TREE: &str = if cfg!(windows) {
    "$p = Start-Process powershell -NoNewWindow -PassThru -ArgumentList \
     '-NoProfile','-Command','Start-Sleep 60'; $p.Id; Start-Sleep 60"
} else {
    "sleep 60 & echo $!; wait"
};

fn process_gone(pid: &str) -> bool {
    if cfg!(windows) {
        let look = format!("if (Get-Process -Id {pid} -ErrorAction SilentlyContinue) {{ exit 1 }}");
        return Command::new("powershell")
            .args(["-NoProfile", "-Command", &look])
            .status()
            .unwrap()
            .success();
    }
    // A zombie counts: nobody may be there to reap it.
    let state = Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&state.stdout).trim().to_owned();
    state.is_empty() || state.starts_with('Z')
}

fn wait_gone(pid: &str) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if process_gone(pid) {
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
fn pid(server: &MockServer) -> String {
    let start = Instant::now();
    loop {
        if let Some(text) = result_for(server, "a2") {
            let pid = text.lines().find(|l| l.trim().parse::<u32>().is_ok());
            assert!(text.starts_with("still running\n"), "{text}");
            return pid.expect("a process id").trim().to_owned();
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
    assert!(wait_gone(&pid), "{pid} survived");
}

/// The terminal window is closed, or somebody ends the program.
#[cfg(unix)]
#[test]
fn a_signal_ends_a_background_command() {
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
        assert!(!process_gone(&pid));
        let sent = Command::new("kill")
            .args([signal, &child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        assert!(wait_gone(&pid), "{pid} survived {signal}");
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{signal}");
        drop(stdin);
    }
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
