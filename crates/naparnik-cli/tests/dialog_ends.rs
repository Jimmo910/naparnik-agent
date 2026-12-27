//! Exit and return to the prompt in the line dialogue.

use std::io::{self, Write as _};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder};
use serde_json::json;

fn dialogue(dir: &tempfile::TempDir, server: &MockServer) -> io::Result<Command> {
    let root = dir.path();
    for name in ["project/.git", "config", "home"] {
        std::fs::create_dir_all(root.join(name))?;
    }
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_naparnik"));
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("NAPARNIK_") {
            cmd.env_remove(name);
        }
    }
    cmd.current_dir(root.join("project"))
        .env("NAPARNIK_CONFIG_DIR", root.join("config"))
        .env("NAPARNIK_DATA_DIR", root.join("data"))
        .env("NAPARNIK_WORKMATE_HOME", root.join("home"))
        .env("HOME", root.join("home"))
        .env("NAPARNIK_BASE_URL", server.url())
        .env("NAPARNIK_API_KEY", "fake-key-dialogue")
        .env("HTTPS_PROXY", "")
        .args(["--no-tui", "--trust-project"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    Ok(cmd)
}

/// Keep stdin open when no script is given. Waiting with `wait` would close it.
fn run(cmd: &mut Command, input: Option<&str>, code: i32) -> io::Result<String> {
    let mut child = cmd.spawn()?;
    if let Some(script) = input {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("stdin"))?;
        stdin.write_all(script.as_bytes())?;
    }
    let start = Instant::now();
    while child.try_wait()?.is_none() {
        if start.elapsed() >= Duration::from_secs(15) {
            if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
                && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
            {
                child.kill()?;
                child.wait()?;
            }
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output()?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(code), "{stderr}");
    Ok(stderr.into_owned())
}

#[test]
fn a_closed_prompt_ends_the_dialogue_even_with_stdin_open() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let server = MockServer::start();
    let (reader, writer) = io::pipe()?;
    drop(reader);
    run(dialogue(&dir, &server)?.stdout(writer), None, 1)?;
    server.verify();
    Ok(())
}

#[test]
fn a_rewind_refused_during_the_start_hook_returns_to_the_prompt() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let server = MockServer::start();
    let conv = "00000000-0000-4000-8000-000000000001";
    let path = format!("/public/v1/conversations/{conv}");
    let created = json!({"uuid": conv, "create_time": "2026-10-01T00:00:00+00:00"});
    server.expect_request(
        Expectation::post("/public/v1/conversations").respond(MockResponse::json(200, &created)),
    );
    let reply = SseBuilder::answer("u1", "a1", "Ответ").into_bytes();
    server.expect_request(
        Expectation::post(&format!("{path}/messages")).respond(MockResponse::sse(reply)),
    );
    let budget = json!({"limits": {"sliding_5h": null, "weekly": null}});
    server.expect_request(
        Expectation::get("/public/v1/budget").respond(MockResponse::json(200, &budget)),
    );
    run(&mut dialogue(&dir, &server)?, Some("Вопрос\n/quit\n"), 0)?;

    let hook = if cfg!(windows) {
        r#"["powershell", "-NoProfile", "-Command", "Start-Sleep 30"]"#
    } else {
        r#"["sleep", "30"]"#
    };
    std::fs::write(
        dir.path().join("config/config.toml"),
        format!("[[hooks]]\nevent = \"session_start\"\ncommand = {hook}\n"),
    )?;
    server.expect_request(
        Expectation::get(&path).respond(MockResponse::json(200, &json!({"uuid": conv}))),
    );
    let stderr = run(
        dialogue(&dir, &server)?.arg("--continue"),
        Some("/rewind\n1\n1\n/quit\n"),
        0,
    )?;
    assert!(
        stderr.contains("вернуться к прежнему сообщению можно только после хода"),
        "{stderr}"
    );
    server.verify();
    Ok(())
}
