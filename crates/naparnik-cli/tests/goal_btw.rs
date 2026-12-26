//! End-to-end: `/goal` and `/btw` in the line dialogue, the real binary against the scripted mock
//! server.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder};
use serde_json::{Value, json};

const CONV: &str = "11111111-2222-3333-4444-555555555555";

struct Home(tempfile::TempDir);

impl Home {
    /// Directories of its own; `settings` are the user's.
    fn new(settings: &str) -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        for name in ["project/.git", "home", "config"] {
            std::fs::create_dir_all(home.dir(name)).unwrap();
        }
        std::fs::write(home.dir("config/config.toml"), settings).unwrap();
        home
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn naparnik(&self, server: &MockServer) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_naparnik"));
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("NAPARNIK_") {
                cmd.env_remove(&name);
            }
        }
        cmd.current_dir(self.dir("project"))
            .env("NAPARNIK_CONFIG_DIR", self.dir("config"))
            .env("NAPARNIK_DATA_DIR", self.dir("data"))
            .env("NAPARNIK_WORKMATE_HOME", self.dir("home"))
            .env("HOME", self.dir("home"))
            .env("NAPARNIK_API_KEY", "fake-key-goal")
            .env("NAPARNIK_BASE_URL", server.url())
            // Keeps the proxy settings of this computer out.
            .env("HTTPS_PROXY", "")
            .arg("--no-tui");
        cmd
    }

    /// Types `input` and ends it only when `until` is on the screen: the turns of a goal go on
    /// while the dialogue waits for input. Returns stdout and stderr.
    fn dialogue(&self, mut cmd: Command, input: &str, until: &str) -> (String, String) {
        let (out, err) = (self.dir("stdout"), self.dir("stderr"));
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(std::fs::File::create(&out).unwrap())
            .stderr(std::fs::File::create(&err).unwrap())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.as_bytes()).unwrap();
        let start = Instant::now();
        while !read(&out).contains(until) && start.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(20));
        }
        if !read(&out).contains(until) {
            // For the failure below: whether the prompt still answers, and the state of the goal.
            let _ = stdin.write_all(b"/goal\n");
            std::thread::sleep(Duration::from_secs(2));
        }
        drop(stdin);
        let status = child.wait().unwrap();
        let (out, err) = (read(&out), read(&err));
        assert!(out.contains(until), "no {until:?}\n{out}\n{err}");
        assert_eq!(status.code(), Some(0), "{out}\n{err}");
        (out, err)
    }
}

/// The text so far; a character cut in the middle is not an error.
fn read(path: &Path) -> String {
    String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned()
}

fn path(rest: &str) -> String {
    format!("/public/v1{rest}")
}

fn expect_create(server: &MockServer) {
    let created = json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"});
    server.expect_request(
        Expectation::post(&path("/conversations")).respond(MockResponse::json(200, &created)),
    );
}

fn expect_message(server: &MockServer, role: &str, parent: Option<&str>, answer: SseBuilder) {
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{CONV}/messages")))
            .json_body_contains(json!({"parent_uuid": parent, "role": role}))
            .respond(MockResponse::sse_chunks(
                vec![answer.into_bytes()],
                Duration::ZERO,
            )),
    );
}

fn expect_budget(server: &MockServer, used: f64) {
    let budget = json!({"limits": {
        "sliding_5h": {"used_percent": used, "resets_at": null},
        "weekly": null,
    }});
    server.expect_request(
        Expectation::get(&path("/budget")).respond(MockResponse::json(200, &budget)),
    );
}

/// A turn that ends without `goal_check`.
fn expect_answer(server: &MockServer, parent: Option<&str>, n: u32, used: f64) {
    let answer = SseBuilder::answer(&format!("u{n}"), &format!("a{n}"), &format!("Ответ {n}."));
    expect_message(server, "user", parent, answer);
    expect_budget(server, used);
}

/// The bodies of the messages sent so far.
fn messages(server: &MockServer) -> Vec<Value> {
    let received = server.received();
    let sent = received.iter().filter(|r| r.path.ends_with("/messages"));
    sent.map(|r| r.json()).collect()
}

fn content(message: &Value) -> &str {
    message["content"].as_str().unwrap()
}

/// The first turn reports nothing: the goal counts as not met and goes on; the second one reports
/// it met.
#[test]
fn a_goal_goes_on_after_an_unclear_turn_until_it_is_met() {
    let home = Home::new("");
    let server = MockServer::start();
    expect_create(&server);
    expect_answer(&server, None, 1, 1.0);
    let calls = [("c1", "goal_check", r#"{"met": true, "reason": "готово"}"#)];
    let sse = SseBuilder::new()
        .user_echo("u2", Some("a1"))
        .assistant_start("a2", "u2")
        .assistant_final("a2", "u2", "", &calls, "tool_calls", None);
    expect_message(&server, "user", Some("a1"), sse);
    let sse = SseBuilder::new()
        .tool_message("t2", "a2", "c1", "goal_check", "ok", None)
        .assistant_start("a3", "t2")
        .assistant_final("a3", "t2", "Всё.", &[], "stop", None);
    expect_message(&server, "tool", Some("a2"), sse);
    expect_budget(&server, 1.0);
    let input = "n\n/goal тесты проходят\n";
    let (out, _) = home.dialogue(home.naparnik(&server), input, "Цель достигнута: готово\n");
    server.verify();
    for mark in ["[цель, ход 1] тесты проходят\n", "[цель, ход 2] тесты"]
    {
        assert!(out.contains(mark), "{out}");
    }
    let sent = messages(&server);
    assert!(sent[0]["tools"].to_string().contains("\"goal_check\""));
    assert!(
        content(&sent[0]).matches("тесты проходят").count() == 1
            && content(&sent[0])
                .contains("/goal тесты проходят\n\n[naparnik command]\n[This is a goal: ")
    );
    assert!(content(&sent[1]).contains("ended without goal_check"));
}

#[test]
fn a_goal_ends_at_the_turn_limit() {
    let home = Home::new("[loop]\nmax_runs = 2\n");
    let server = MockServer::start();
    expect_create(&server);
    expect_answer(&server, None, 1, 1.0);
    expect_answer(&server, Some("a1"), 2, 1.0);
    let end = "Цель снята: сделано ходов: 2 (предел [loop] max_runs), условие не выполнено.\n";
    home.dialogue(home.naparnik(&server), "n\n/goal x\n", end);
    server.verify();
}

/// The model only talks: the key's limit is not spent on the same turn again and again.
#[test]
fn a_goal_ends_after_three_turns_that_did_nothing() {
    let home = Home::new("");
    let server = MockServer::start();
    expect_create(&server);
    for (parent, n) in [(None, 1), (Some("a1"), 2), (Some("a2"), 3)] {
        expect_answer(&server, parent, n, 1.0);
    }
    let end = "поставьте цель снова: /goal <условие>.\n";
    let (out, _) = home.dialogue(home.naparnik(&server), "n\n/goal x\n", end);
    server.verify();
    assert!(out.contains("Цель снята: 3 хода подряд"), "{out}");
}

#[test]
fn a_goal_ends_at_the_threshold_of_the_key_limit() {
    let home = Home::new("");
    let server = MockServer::start();
    expect_create(&server);
    expect_answer(&server, None, 1, 98.0);
    // The time the limits are reset.
    expect_budget(&server, 98.0);
    let end = "Цель снята: использование лимита ключа достигло 97 % (budget.stop_percent).\n";
    home.dialogue(home.naparnik(&server), "n\n/goal x\n", end);
    server.verify();
}

#[test]
fn goal_shows_its_state_and_goal_stop_ends_it() {
    let home = Home::new("");
    let server = MockServer::start();
    expect_create(&server);
    expect_answer(&server, None, 1, 1.0);
    let input = "n\n/goal x\n/goal\n/goal stop\n/goal\n/help\n";
    let (out, _) = home.dialogue(home.naparnik(&server), input, "/btw <вопрос>");
    server.verify();
    for part in [
        "Цель: x\n  ход 1 из 50, прошло ",
        "условие считается невыполненным",
        "Цель снята: по команде.\n",
        "Цели нет. Поставить: /goal <условие>\n",
        "  /goal <условие>",
    ] {
        assert!(out.contains(part), "{part}\n{out}");
    }
}

/// The message after `/btw` goes under the answer before it, and a resumed session does not know
/// the question.
#[test]
fn btw_stays_out_of_the_conversation() {
    let home = Home::new("");
    let server = MockServer::start();
    expect_create(&server);
    expect_answer(&server, None, 1, 1.0);
    let side = SseBuilder::answer("side-u", "side-a", "Сторонний ответ.");
    expect_message(&server, "user", Some("a1"), side);
    expect_budget(&server, 1.0);
    expect_answer(&server, Some("a1"), 2, 1.0);
    let input = "n\nраз\n/btw почему так?\nдва\n";
    let (out, err) = home.dialogue(home.naparnik(&server), input, "Ответ 2.");
    server.verify();
    assert!(out.contains("Сторонний ответ."), "{out}");
    assert!(
        err.contains("в разговоре не остались ни вопрос, ни ответ"),
        "{err}"
    );
    let sent = messages(&server);
    assert!(content(&sent[1]).ends_with("почему так?"));
    assert!(sent[1]["tools"].as_array().is_none_or(Vec::is_empty));

    let conversation = path(&format!("/conversations/{CONV}"));
    server.expect_request(
        Expectation::get(&conversation).respond(MockResponse::json(200, &json!({"uuid": CONV}))),
    );
    expect_answer(&server, Some("a2"), 3, 1.0);
    let mut cmd = home.naparnik(&server);
    cmd.arg("--continue");
    let (_, err) = home.dialogue(cmd, "три\n", "Ответ 3.");
    server.verify();
    assert!(err.contains("Ответ 2."), "{err}");
    assert!(
        !err.contains("почему") && !err.contains("Сторонний"),
        "{err}"
    );
}
