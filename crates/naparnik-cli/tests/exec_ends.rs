//! How exec and the line dialogue end when the reader goes away or a signal arrives.

use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use std::{fs, io};

use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder};
use serde_json::json;
use tempfile::TempDir;

const CONV: &str = "00000000-0000-4000-8000-000000000001";
const CREATE: &str = "/public/v1/conversations";
const TASK: &str = "test-queued-task";
const BIN: &str = env!("CARGO_BIN_EXE_naparnik");

fn exec(dir: &TempDir, server: &MockServer) -> io::Result<Command> {
    command(dir, server, Command::new(BIN), TASK)
}

fn command(dir: &TempDir, server: &MockServer, cmd: Command, task: &str) -> io::Result<Command> {
    let mut cmd = program(dir, server, cmd)?;
    cmd.args(["exec", "--ignore-budget", task]);
    Ok(cmd)
}

fn program(dir: &TempDir, server: &MockServer, mut cmd: Command) -> io::Result<Command> {
    let root = dir.path();
    for name in ["project/.git", "home", "config"] {
        fs::create_dir_all(root.join(name))?;
    }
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
        .stderr(Stdio::piped());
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

fn hosted_ci() -> bool {
    std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
        && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
}

struct Run(Child);

impl Run {
    fn status(&mut self) -> io::Result<ExitStatus> {
        // Do not drain stdout, even while waiting for a blocked writer to exit.
        let start = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait()? {
                return Ok(status);
            }
            if start.elapsed() >= Duration::from_secs(8) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn check_exit(&mut self, code: i32) -> io::Result<()> {
        assert_eq!(self.status()?.code(), Some(code));
        Ok(())
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        if hosted_ci() && matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(2) && matches!(self.0.try_wait(), Ok(None))
            {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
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
            let mut run = Run(cmd.spawn()?);
            if json || option == "--ephemeral" {
                // JSON prints session_started before there is anything to delete.
                wait_for(30, || server.received().len() >= 2);
            }
            drop(run.0.stdout.take());
            if option == "--ephemeral" {
                drop(run.0.stderr.take());
            }
            run.check_exit(1)?;
            server.verify();
        }
    }
    Ok(())
}

#[cfg(unix)]
mod signals {
    use std::io::{BufRead as _, Write as _};
    use std::sync::Arc;

    use naparnik_testkit::{running_pid, wait_until_gone, write_executable};
    use tokio::sync::Notify;

    use super::*;

    const CONFIG: &str = "config/config.toml";

    impl Run {
        // The PID belongs to our own unreaped child. Never signal an id read from a file.
        fn signal(&mut self, signal: &str) -> io::Result<()> {
            assert!(hosted_ci());
            if self.0.try_wait()?.is_some() {
                return Ok(());
            }
            let pid = self.0.id();
            assert!(pid > 1);
            let kill = Command::new("/bin/kill")
                .args([signal, &pid.to_string()])
                .spawn()?;
            assert!(Run(kill).status()?.success() || self.0.try_wait()?.is_some());
            Ok(())
        }

        fn interrupt_until_exit(&mut self) -> io::Result<()> {
            let start = Instant::now();
            let mut next = Duration::ZERO;
            while self.0.try_wait()?.is_none() {
                assert!(start.elapsed() < Duration::from_secs(8), "still running");
                if start.elapsed() >= next {
                    self.signal("-INT")?;
                    next = start.elapsed() + Duration::from_millis(300);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            self.check_exit(130)
        }
    }

    enum Mode {
        Normal,
        FullPipe,
        Nohup,
        IgnoreTerm,
    }

    async fn foreground(signal: &str, code: i32, mode: Mode) -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let server = MockServer::start();
        create(&server, Duration::ZERO);
        let text = "x".repeat(if matches!(mode, Mode::FullPipe) {
            2 * 1024 * 1024
        } else {
            0
        });
        let args = json!({"command": "echo $$ > pid; sleep 60"}).to_string();
        let calls = [("c1", "run_command", args.as_str())];
        let answer = SseBuilder::new()
            .user_echo("u1", None)
            .assistant_start("a1", "u1")
            .text("a1", &text)
            .assistant_final("a1", "u1", &text, &calls, "tool_calls", None);
        let release = Arc::new(Notify::new());
        let response = MockResponse::sse_paused(Vec::new(), release.clone(), answer.into_bytes());
        server.expect_request(message().respond(response));
        let closed =
            SseBuilder::new().tool_message("t1", "a1", "c1", "run_command", "rejected", None);
        server.expect_request(message().respond(MockResponse::sse(closed.into_bytes())));
        let (mut cmd, ignored) = match mode {
            Mode::Nohup => {
                let mut nohup = Command::new("nohup");
                nohup.arg(BIN);
                (command(&dir, &server, nohup, TASK)?, Some("-HUP"))
            }
            Mode::IgnoreTerm => {
                let mut shell = Command::new("/bin/sh");
                shell.args(["-c", r#"trap '' TERM; exec "$@""#, "sh", BIN]);
                (command(&dir, &server, shell, TASK)?, Some("-TERM"))
            }
            _ => (exec(&dir, &server)?, None),
        };
        // The shell's PID must be visible from the test, also on Linux with bwrap installed.
        fs::write(dir.path().join(CONFIG), "[sandbox]\nmode = \"off\"\n")?;
        let mut run = Run(cmd.arg("--yolo").spawn()?);
        if let Some(ignored) = ignored {
            wait_for(30, || server.received().len() == 2);
            run.signal(ignored)?;
        }
        // Only a child that survives the ignored signal can write the marker.
        release.notify_one();
        let pid = running_pid(&dir.path().join("project/pid")).await?;
        if signal == "-INT" {
            run.interrupt_until_exit()?;
        } else {
            run.signal(signal)?;
            run.check_exit(code)?;
        }
        wait_until_gone(pid).await?;
        server.verify();
        Ok(())
    }

    #[tokio::test]
    async fn termination_stops_the_foreground_command() -> io::Result<()> {
        if hosted_ci() {
            foreground("-TERM", 143, Mode::Normal).await?;
            foreground("-HUP", 129, Mode::Normal).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn nohup_ignores_hangup_but_term_still_stops_the_command() -> io::Result<()> {
        if hosted_ci() {
            foreground("-TERM", 143, Mode::Nohup).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn ignoring_term_does_not_disable_hangup() -> io::Result<()> {
        if hosted_ci() {
            foreground("-HUP", 129, Mode::IgnoreTerm).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_full_pipe_does_not_prevent_a_forced_exit() -> io::Result<()> {
        if hosted_ci() {
            foreground("-INT", 130, Mode::FullPipe).await?;
            foreground("-TERM", 143, Mode::FullPipe).await?;
            foreground("-HUP", 129, Mode::FullPipe).await?;
        }
        Ok(())
    }

    #[test]
    fn term_during_the_final_worktree_check_keeps_the_copy() -> io::Result<()> {
        if hosted_ci() {
            signal_during_check(false, "-TERM", 143)?;
        }
        Ok(())
    }

    #[test]
    fn signals_after_the_line_dialogue_interrupt_the_final_worktree_check() -> io::Result<()> {
        if !hosted_ci() {
            return Ok(());
        }
        signal_during_check(true, "-TERM", 143)?;
        signal_during_check(true, "-HUP", 129)
    }

    fn signal_during_check(dialogue: bool, signal: &str, code: i32) -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let server = MockServer::start();
        let mut cmd = if dialogue {
            let mut cmd = program(&dir, &server, Command::new(BIN))?;
            cmd.args(["--no-tui", "--trust-project"])
                .stdin(Stdio::piped());
            cmd
        } else {
            exec(&dir, &server)?
        };
        for args in [
            &["init", "-q"][..],
            &["commit", "--allow-empty", "-qm", "initial"],
        ] {
            let git = Command::new("git")
                .current_dir(dir.path().join("project"))
                .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
                .args(args)
                .spawn()?;
            Run(git).check_exit(0)?;
        }
        // Worktree checks refuse a git in any directory open to commands,
        // including the system temporary directory.
        let bin = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
        write_executable(
            &bin.path().join("git"),
            r#"#!/bin/sh
if test -f "$HOME/armed"; then
    pwd > "$HOME/checking"
    exec sleep 30
fi
exec /usr/bin/git "$@"
"#,
        )?;
        create(&server, Duration::ZERO);
        let release = Arc::new(Notify::new());
        let answer = SseBuilder::answer("u1", "a1", "done").into_bytes();
        let response = MockResponse::sse_paused(Vec::new(), release.clone(), answer);
        server.expect_request(message().respond(response));
        let limit = json!({"used_percent": 1.0, "resets_at": null});
        let budget = json!({"limits": {"sliding_5h": limit, "weekly": limit}});
        server.expect_request(
            Expectation::get("/public/v1/budget").respond(MockResponse::json(200, &budget)),
        );
        let errors = dir.path().join("errors");
        let mut run = Run(cmd
            .env("PATH", format!("{}:/usr/bin:/bin", bin.path().display()))
            .stderr(fs::File::create(&errors)?)
            .arg("--worktree=sample")
            .spawn()?);
        if let Some(mut stdin) = run.0.stdin.take() {
            writeln!(stdin, "{TASK}")?;
        }
        wait_for(30, || {
            server.received().len() == 2 || matches!(run.0.try_wait(), Ok(Some(_)))
        });
        assert_eq!(
            server.received().len(),
            2,
            "{}",
            fs::read_to_string(&errors)?
        );
        fs::write(dir.path().join("home/armed"), "")?;
        release.notify_one();
        let marker = dir.path().join("home/checking");
        wait_for(30, || {
            marker.metadata().is_ok_and(|m| m.len() > 0) || matches!(run.0.try_wait(), Ok(Some(_)))
        });
        assert!(marker.exists(), "{}", fs::read_to_string(errors)?);
        run.signal(signal)?;
        run.check_exit(code)?;
        let copy = fs::read_to_string(marker)?;
        assert!(std::path::Path::new(copy.trim()).join(".git").is_file());
        server.verify();
        Ok(())
    }

    #[test]
    fn closing_after_session_started_waits_for_the_id_or_warns() -> io::Result<()> {
        if !hosted_ci() {
            return Ok(());
        }
        for seconds in [0, 1, 20] {
            let dir = tempfile::tempdir()?;
            let server = MockServer::start();
            create(&server, Duration::from_secs(seconds));
            if seconds < 20 {
                delete(&server);
            }
            let mut cmd = command(&dir, &server, Command::new(BIN), "-")?;
            fs::write(
                dir.path().join(CONFIG),
                "[[hooks]]\nevent = \"user_message\"\ncommand = [\"sh\", \"-c\", \"echo ready > created; exec sleep 20\"]\n",
            )?;
            // The user_message line cannot fit in the pipe. The reader closes before
            // conversation_started whether the id is queued, on its way or too late.
            let prompt = dir.path().join("prompt");
            fs::write(&prompt, "x".repeat(2 * 1024 * 1024))?;
            let errors = dir.path().join("errors");
            let mut run = Run(cmd
                .args(["--no-session", "--json"])
                .stdin(fs::File::open(prompt)?)
                .stderr(fs::File::create(&errors)?)
                .spawn()?);
            wait_for(30, || !server.received().is_empty());
            if seconds == 0 {
                wait_for(15, || dir.path().join("project/created").exists());
            }
            let stdout = run
                .0
                .stdout
                .take()
                .ok_or_else(|| io::Error::other("no stdout"))?;
            let (send, recv) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut reader = io::BufReader::new(stdout);
                let mut line = String::new();
                let result = reader.read_line(&mut line);
                drop(reader);
                let _ = send.send(result.map(|_| line));
            });
            let line = recv
                .recv_timeout(Duration::from_secs(5))
                .map_err(io::Error::other)??;
            assert!(line.contains("session_started"), "{line}");
            run.check_exit(1)?;
            if seconds == 20 {
                let warning = fs::read_to_string(errors)?;
                assert!(
                    warning.contains("Диалог мог остаться на сервере"),
                    "{warning}"
                );
            }
            server.verify();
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
