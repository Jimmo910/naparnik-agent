//! How a run of exec ends when the reader goes away or a signal arrives.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, io};

use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder};
use serde_json::json;
use tempfile::TempDir;

const CONV: &str = "00000000-0000-4000-8000-000000000001";
const CREATE: &str = "/public/v1/conversations";
const TASK: &str = "test-queued-task";

fn exec(dir: &TempDir, server: &MockServer) -> io::Result<Command> {
    let root = dir.path();
    for name in ["project/.git", "home", "config"] {
        fs::create_dir_all(root.join(name))?;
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
        .env("NAPARNIK_API_KEY", "fake-key-exec-ends")
        .env("HTTPS_PROXY", "")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args(["exec", "--ignore-budget", TASK]);
    Ok(cmd)
}

fn create(server: &MockServer, delay: Duration) {
    let body = json!({"uuid": CONV, "create_time": "2026-10-01T00:00:00+00:00"});
    server.expect_request(
        Expectation::post(CREATE).respond(MockResponse::json(200, &body).delay(delay)),
    );
}

fn delete(server: &MockServer) {
    server.expect_request(
        Expectation::delete(&format!("{CREATE}/{CONV}")).respond(MockResponse::empty(204)),
    );
}

fn message() -> Expectation {
    Expectation::post(&format!("{CREATE}/{CONV}/messages"))
}

fn wait_for(seconds: u64, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(seconds), "timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_closed_output_still_deletes_the_conversation() -> io::Result<()> {
    for option in ["--no-session", "--ephemeral"] {
        for json in [false, true] {
            let dir = tempfile::tempdir()?;
            let server = MockServer::start();
            create(&server, Duration::ZERO);
            // Keep the turn open so only the write error can end it.
            let prefix = SseBuilder::new()
                .user_echo("u1", None)
                .assistant_start("a1", "u1")
                .text("a1", "answer")
                .into_bytes();
            let reply = MockResponse::sse_paused(prefix, Default::default(), Vec::new());
            server.expect_request(message().respond(reply.delay(Duration::from_secs(1))));
            delete(&server);
            let mut cmd = exec(&dir, &server)?;
            cmd.arg(option);
            if json {
                cmd.arg("--json");
            } else {
                let (reader, writer) = io::pipe()?;
                drop(reader);
                cmd.stdout(writer);
            }
            let mut child = cmd.spawn()?;
            if json || option == "--ephemeral" {
                // JSON prints session_started before there is anything to delete.
                wait_for(30, || server.received().len() >= 2);
            }
            drop(child.stdout.take());
            if option == "--ephemeral" {
                drop(child.stderr.take());
            }
            let output = child.wait_with_output()?;
            assert_eq!(output.status.code(), Some(1), "{option}, json={json}");
            server.verify();
        }
    }
    Ok(())
}

#[cfg(unix)]
mod signals {
    use std::process::Child;

    use naparnik_testkit::{running_pid, wait_until_gone};

    use super::*;

    const CONFIG: &str = "config/config.toml";

    fn hosted_ci() -> bool {
        std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
    }

    struct Run(Child);

    impl Run {
        // The PID belongs to our own unreaped child. Never signal an id read from a file.
        fn signal(&mut self, signal: &str) -> io::Result<()> {
            assert!(hosted_ci() && self.0.try_wait()?.is_none());
            let pid = self.0.id();
            assert!(pid > 1);
            let sent = Command::new("/bin/kill")
                .args([signal, &pid.to_string()])
                .status()?;
            assert!(sent.success());
            Ok(())
        }

        fn check_exit(&mut self, code: i32) -> io::Result<()> {
            // Do not drain stdout, even while waiting for a blocked writer to exit.
            wait_for(8, || matches!(self.0.try_wait(), Ok(Some(_))));
            assert_eq!(self.0.wait()?.code(), Some(code));
            Ok(())
        }
    }

    impl Drop for Run {
        fn drop(&mut self) {
            if matches!(self.0.try_wait(), Ok(None)) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }

    async fn foreground(signal: &str, code: i32, full_pipe: bool) -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let server = MockServer::start();
        create(&server, Duration::ZERO);
        let text = "x".repeat(if full_pipe { 2 * 1024 * 1024 } else { 0 });
        let args = json!({"command": "echo $$ > pid; sleep 60"}).to_string();
        let calls = [("c1", "run_command", args.as_str())];
        let answer = SseBuilder::new()
            .user_echo("u1", None)
            .assistant_start("a1", "u1")
            .text("a1", &text)
            .assistant_final("a1", "u1", &text, &calls, "tool_calls", None);
        server.expect_request(message().respond(MockResponse::sse(answer.into_bytes())));
        let closed =
            SseBuilder::new().tool_message("t1", "a1", "c1", "run_command", "rejected", None);
        server.expect_request(message().respond(MockResponse::sse(closed.into_bytes())));
        let mut cmd = exec(&dir, &server)?;
        // The shell's PID must be visible from the test, also on Linux with bwrap installed.
        fs::write(dir.path().join(CONFIG), "[sandbox]\nmode = \"off\"\n")?;
        let mut run = Run(cmd.arg("--yolo").spawn()?);
        let pid = running_pid(&dir.path().join("project/pid")).await?;
        run.signal(signal)?;
        if signal == "-INT" {
            tokio::time::sleep(Duration::from_millis(300)).await;
            run.signal(signal)?;
        }
        run.check_exit(code)?;
        wait_until_gone(pid).await?;
        server.verify();
        Ok(())
    }

    #[tokio::test]
    async fn termination_stops_the_foreground_command() -> io::Result<()> {
        if hosted_ci() {
            foreground("-TERM", 143, false).await?;
            foreground("-HUP", 129, false).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_full_pipe_does_not_prevent_a_forced_exit() -> io::Result<()> {
        if hosted_ci() {
            foreground("-INT", 130, true).await?;
            foreground("-TERM", 143, true).await?;
            foreground("-HUP", 129, true).await?;
        }
        Ok(())
    }

    #[test]
    fn a_failed_conversation_started_line_keeps_the_id_for_deletion() -> io::Result<()> {
        if !hosted_ci() {
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let server = MockServer::start();
        create(&server, Duration::from_secs(1));
        delete(&server);
        let mut cmd = exec(&dir, &server)?;
        // Hold the message after creation so the shutdown cannot race its POST.
        fs::write(
            dir.path().join(CONFIG),
            "[[hooks]]\nevent = \"user_message\"\ncommand = [\"sleep\", \"20\"]\n",
        )?;
        let mut run = Run(cmd.args(["--no-session", "--json"]).spawn()?);
        wait_for(30, || !server.received().is_empty());
        drop(run.0.stdout.take());
        run.check_exit(1)?;
        server.verify();
        Ok(())
    }

    fn task_in_journal(dir: &TempDir) -> bool {
        naparnik_core::session::list_journal_files(&dir.path().join("data"))
            .iter()
            .any(|file| fs::read_to_string(&file.path).is_ok_and(|text| text.contains(TASK)))
    }

    #[test]
    fn ctrl_c_during_the_start_hook_cancels_the_queued_task() -> io::Result<()> {
        if !hosted_ci() {
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let server = MockServer::start();
        let mut cmd = exec(&dir, &server)?;
        fs::write(
            dir.path().join(CONFIG),
            "[[hooks]]\nevent = \"session_start\"\ncommand = [\"sh\", \"-c\", \"echo ready > marker; sleep 30\"]\n",
        )?;
        let mut run = Run(cmd.spawn()?);
        wait_for(20, || {
            dir.path().join("project/marker").exists() && task_in_journal(&dir)
        });
        run.signal("-INT")?;
        run.check_exit(130)?;
        // With --ignore-budget even the first POST /conversations would be unexpected.
        server.verify();
        Ok(())
    }
}
