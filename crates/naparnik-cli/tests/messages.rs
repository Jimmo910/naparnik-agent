//! Messages from commands and the line dialogue against a scripted server.

use std::io::{self, Write as _};
use std::process::{Command, Output, Stdio};

use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder};
use serde_json::json;

const BUDGET: &str = "/public/v1/budget";

fn command(root: &std::path::Path, server: &MockServer) -> io::Result<Command> {
    let project = root.join("project");
    let home = root.join("home");
    std::fs::create_dir_all(project.join(".git"))?;
    std::fs::create_dir_all(&home)?;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_naparnik"));
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("NAPARNIK_") {
            cmd.env_remove(name);
        }
    }
    cmd.current_dir(project)
        .env("HOME", &home)
        .env("NAPARNIK_WORKMATE_HOME", &home)
        .env("NAPARNIK_CONFIG_DIR", root.join("config"))
        .env("NAPARNIK_DATA_DIR", root.join("data"))
        .env("NAPARNIK_API_KEY", "fake-key-messages")
        .env("NAPARNIK_BASE_URL", server.url())
        .env("HTTPS_PROXY", "")
        .env("NO_PROXY", "127.0.0.1");
    Ok(cmd)
}

fn response() -> MockResponse {
    MockResponse::json(400, &json!({"error": "first\rsecond\u{1b}[2J\r\nthird"}))
}

fn display_lines(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lines = if cfg!(windows) {
        text.replace("\r\n", "\n")
    } else {
        text.into_owned()
    };
    assert!(!lines.contains(['\r', '\x1b']), "{lines:?}");
    lines
}

fn check_message(output: &Output, code: i32) {
    let stderr = display_lines(&output.stderr);
    assert_eq!(output.status.code(), Some(code), "{stderr:?}");
    assert!(stderr.contains("HTTP 400"), "{stderr:?}");
    assert!(
        stderr.contains("first\\x0dsecond\\x1b[2J\nthird"),
        "{stderr:?}"
    );
}

#[test]
fn budget_shows_the_reset_text_in_the_common_format() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let server = MockServer::start();
    let limit = json!({"used_percent": 12.5, "resets_at": "first\rsecond\u{1b}[2J"});
    let body = json!({"limits": {"sliding_5h": limit, "weekly": null}});
    server.expect_request(Expectation::get(BUDGET).respond(MockResponse::json(200, &body)));
    let output = command(root.path(), &server)?.arg("budget").output()?;
    assert!(output.status.success(), "{output:?}");
    let stdout = display_lines(&output.stdout);
    assert!(
        stdout.contains(r"12.5 % (сброс first\x0dsecond\x1b[2J)"),
        "{stdout:?}"
    );
    server.verify();
    Ok(())
}

#[test]
fn budget_shows_the_server_message() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let server = MockServer::start();
    server.expect_request(Expectation::get(BUDGET).respond(response()));
    let output = command(root.path(), &server)?.arg("budget").output()?;
    check_message(&output, 1);
    server.verify();
    Ok(())
}

#[test]
fn the_line_dialogue_shows_the_budget_message_and_continues() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let server = MockServer::start();
    server.expect_request(Expectation::get(BUDGET).respond(response()));
    let mut child = command(root.path(), &server)?
        .args(["--no-tui", "--trust-project"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(b"/budget\n/quit\n")?;
    check_message(&child.wait_with_output()?, 0);
    server.verify();
    Ok(())
}

#[test]
fn the_deletion_warning_shows_the_server_message() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let server = MockServer::start();
    let id = "00000000-0000-4000-8000-000000000001";
    let path = format!("/public/v1/conversations/{id}");
    let budget = || {
        let limits = json!({"limits": {"sliding_5h": null, "weekly": null}});
        Expectation::get(BUDGET).respond(MockResponse::json(200, &limits))
    };
    server.expect_request(budget());
    let created = json!({"uuid": id, "create_time": "2026-01-01T00:00:00+00:00"});
    server.expect_request(
        Expectation::post("/public/v1/conversations").respond(MockResponse::json(200, &created)),
    );
    let answer = SseBuilder::answer("u1", "a1", "ok").into_bytes();
    server.expect_request(
        Expectation::post(&format!("{path}/messages")).respond(MockResponse::sse(answer)),
    );
    server.expect_request(budget());
    server.expect_request(Expectation::delete(&path).respond(response()));
    let output = command(root.path(), &server)?
        .args(["exec", "--no-session", "q"])
        .output()?;
    check_message(&output, 0);
    server.verify();
    Ok(())
}
