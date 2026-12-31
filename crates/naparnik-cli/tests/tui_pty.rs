//! Pty smoke test of the TUI: the real binary in a pseudo-terminal against the scripted mock
//! server. The terminal side is `scripts/tui-smoke.py` (a pty and the `pyte` emulator); this test
//! scripts the server, runs the driver and checks what the server and the journal saw.
//!
//! Ignored by default (it needs Python with pyte); `scripts/pty-smoke.sh` runs it on Linux and
//! macOS with `NAPARNIK_PTY_PYTHON` pointing at the interpreter of a venv with pyte.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder, split_every};
use serde_json::{Value, json};

const FAKE_KEY: &str = "fake-key-pty-5b1d";
const CONV: &str = "11111111-2222-3333-4444-555555555555";

fn p(rest: &str) -> String {
    format!("/public/v1{rest}")
}

struct Sandbox {
    tmp: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("project").join(".git")).unwrap();
        std::fs::create_dir_all(tmp.path().join("home")).unwrap();
        Self { tmp }
    }

    fn project(&self) -> PathBuf {
        self.tmp.path().join("project")
    }

    /// The environment of the binary: sandboxed directories, the mock server, the fake key; no
    /// other `NAPARNIK_*` variable.
    fn env(&self, base_url: &str, key: bool) -> Value {
        let mut env = serde_json::Map::new();
        for (name, value) in std::env::vars() {
            if !name.starts_with("NAPARNIK_") && !name.starts_with("NO_COLOR") {
                env.insert(name, Value::String(value));
            }
        }
        let path = |p: &Path| Value::String(p.to_str().unwrap().to_owned());
        let root = self.tmp.path();
        env.insert("NAPARNIK_CONFIG_DIR".into(), path(&root.join("config")));
        env.insert("NAPARNIK_DATA_DIR".into(), path(&root.join("data")));
        env.insert("HOME".into(), path(&root.join("home")));
        // The user's `.workmate`: on Windows the home comes from the profile, not `HOME`.
        env.insert("NAPARNIK_WORKMATE_HOME".into(), path(&root.join("home")));
        env.insert(
            "XDG_CONFIG_HOME".into(),
            path(&root.join("home").join(".config")),
        );
        env.insert("NAPARNIK_BASE_URL".into(), base_url.into());
        // Keeps the proxy settings of this computer out.
        env.insert("HTTPS_PROXY".into(), "".into());
        if key {
            env.insert("NAPARNIK_API_KEY".into(), FAKE_KEY.into());
        }
        // The diagnostic log of a TUI that stops ticking (naparnik_tui::stall), printed by
        // `drive_with` when anything was logged.
        env.insert(
            "NAPARNIK_TUI_STALL_LOG".into(),
            path(&root.join("tui-stall.log")),
        );
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("LANG".into(), "C.UTF-8".into());
        env.insert("LC_ALL".into(), "C.UTF-8".into());
        // A remote session: what a test selects never reaches the clipboard of the machine.
        env.insert("SSH_CONNECTION".into(), "192.0.2.1 1 192.0.2.2 22".into());
        // A fixed local time zone (UTC+7 as a POSIX rule).
        env.insert("TZ".into(), "<+07>-7".into());
        Value::Object(env)
    }

    /// The journal files (`<data>/sessions/<YYYY>/<MM>/<id>.jsonl`).
    fn journals(&self) -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "jsonl") {
                    out.push(path);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.tmp.path().join("data").join("sessions"), &mut out);
        out
    }

    /// Runs the driver on `scenario`; returns its `RESULT` object (panics with its output when a
    /// check failed).
    #[allow(clippy::panic, clippy::print_stdout)] // test helper: panicking fails the test
    fn drive(&self, server: &MockServer, scenario: &str) -> Value {
        self.drive_with(server, scenario, true)
    }

    /// [`Self::drive`]; `key`: put the fake key into `NAPARNIK_API_KEY`.
    fn drive_with(&self, server: &MockServer, scenario: &str, key: bool) -> Value {
        let config = json!({
            "binary": env!("CARGO_BIN_EXE_naparnik"),
            "cwd": self.project(),
            "env": self.env(&server.url(), key),
            "scenario": scenario,
        });
        let config_path = self.tmp.path().join("pty.json");
        std::fs::write(&config_path, config.to_string()).unwrap();
        let python = std::env::var("NAPARNIK_PTY_PYTHON").unwrap_or_else(|_| "python3".into());
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/tui-smoke.py");
        let output = Command::new(python)
            .arg(script)
            .arg(&config_path)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr);
        // The screens of every step, for the log of scripts/pty-smoke.sh (the test is ignored by
        // default; written past the harness's capture like the skip lines of other tests).
        let _ = writeln!(std::io::stdout(), "{stdout}");
        let stalls =
            std::fs::read_to_string(self.tmp.path().join("tui-stall.log")).unwrap_or_default();
        let stalls: Vec<&str> = stalls
            .lines()
            .filter(|l| !l.contains(" started, "))
            .collect();
        if !stalls.is_empty() {
            let _ = writeln!(std::io::stdout(), "TUI stall log:\n{}", stalls.join("\n"));
        }
        assert!(
            output.status.success(),
            "the driver failed:\n{stdout}\n{stderr}"
        );
        assert!(!stdout.contains(FAKE_KEY), "the key leaked:\n{stdout}");
        let result = stdout.lines().find_map(|l| l.strip_prefix("RESULT "));
        assert!(result.is_some(), "no RESULT line:\n{stdout}");
        serde_json::from_str(result.unwrap()).unwrap()
    }
}

fn slow(sse: &[u8], delay_ms: u64) -> MockResponse {
    MockResponse::sse_chunks(split_every(sse, 97), Duration::from_millis(delay_ms))
}

fn expect_status_budget(server: &MockServer, requests: usize) {
    let budget = json!({"limits": {
        "sliding_5h": {"used_percent": 12.5, "resets_at": "2026-12-17T20:43:00.252105+00:00"},
        "weekly": {"used_percent": 3.0, "resets_at": null}}});
    for _ in 0..requests {
        server.expect_any_order(
            Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget)),
        );
    }
}

#[test]
#[ignore = "needs python3 with pyte (NAPARNIK_PTY_PYTHON); run by scripts/pty-smoke.sh"]
fn a_turn_with_an_approval_a_resize_and_status_in_a_pty() {
    let sb = Sandbox::new();
    let server = approval_turn();
    expect_status_budget(&server, 2);
    let result = sb.drive(&server, "turn");
    server.verify();
    assert_eq!(result["queries_after"], 0);
    // Idle after the turn the viewport is only as tall as it needs: no gap above the input.
    assert!(result["idle_empty_rows"].as_u64().unwrap() <= 1, "{result}");
    let screen = result["screen"].as_str().unwrap();
    assert!(
        screen.contains("Лимиты     за 5 часов 12,5 %, за неделю 3 %"),
        "{screen}"
    );
    check_approved(&server);
}

fn approval_question() -> MockServer {
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&p("/conversations")).respond(MockResponse::json(
            200,
            &json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
        )),
    );
    // The first answer streams 24 lines (long enough to fill the screen and slow enough for the
    // resize to land in the middle), then asks to run a command.
    let mut first = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1");
    let mut streamed = String::new();
    for i in 1..=24 {
        let line = format!("Строка {i} ответа.\n");
        first = first.text("a1", &line);
        streamed.push_str(&line);
    }
    let call = r#"{"command": "echo smoke-ok"}"#;
    let first = first
        .assistant_final(
            "a1",
            "u1",
            &streamed,
            &[("c1", "run_command", call)],
            "tool_calls",
            None,
        )
        .into_bytes();
    server.expect_request(
        Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
            .json_body_contains(json!({"parent_uuid": null, "role": "user"}))
            .respond(slow(&first, 60)),
    );
    server
}

fn approval_turn() -> MockServer {
    let server = approval_question();
    let done = "Команда выполнена: smoke-ok готов.";
    let second = SseBuilder::new()
        .tool_message("t1", "a1", "c1", "run_command", "ok", Some("..."))
        .assistant_start("a2", "t1")
        .text("a2", done)
        .assistant_final("a2", "t1", done, &[], "stop", None)
        .into_bytes();
    server.expect_request(
        Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
            .json_body_contains(json!({"parent_uuid": "a1", "role": "tool"}))
            .respond(slow(&second, 20)),
    );
    server
}

fn check_approved(server: &MockServer) {
    // The command ran after the approval and its output went back to the model.
    let sent = server
        .received()
        .into_iter()
        .find(|r| r.path.ends_with("/messages") && r.json()["role"] == "tool")
        .unwrap()
        .json();
    let content = &sent["content"][0];
    assert_eq!(content["tool_call_id"], "c1");
    assert_eq!(content["status"], "ok", "{sent}");
    assert!(content.to_string().contains("smoke-ok"), "{sent}");
}

#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn the_permission_hint_guides_the_user_to_the_comment() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let sb = Sandbox::new();
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&p("/conversations")).respond(MockResponse::json(
            200,
            &json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
        )),
    );
    let call = ("c1", "run_command", r#"{"command": "echo smoke-ok"}"#);
    let question = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final("a1", "u1", "", &[call], "tool_calls", None);
    let done = "Команда отменена.";
    let reply = SseBuilder::new()
        .tool_message("t1", "a1", "c1", "run_command", "rejected", Some("n"))
        .assistant_start("a2", "t1")
        .text("a2", done)
        .assistant_final("a2", "t1", done, &[], "stop", None);
    let messages = p(&format!("/conversations/{CONV}/messages"));
    server.expect_request(
        Expectation::post(&messages)
            .json_body_contains(json!({"role": "user"}))
            .respond(MockResponse::sse(question.into_bytes())),
    );
    server.expect_request(
        Expectation::post(&messages)
            .json_body_contains(json!({
                "role": "tool",
                "content": [{"tool_call_id": "c1", "status": "rejected", "content": "n"}]
            }))
            .respond(MockResponse::sse(reply.into_bytes())),
    );
    expect_status_budget(&server, 1);
    sb.drive(&server, "comment-tab");
    server.verify();
}

#[test]
#[ignore = "needs python3 with pyte (NAPARNIK_PTY_PYTHON); run by scripts/pty-smoke.sh"]
fn adaptive_mode_needs_no_cursor_reply_and_restores_the_terminal() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_status_budget(&server, 1);
    let result = sb.drive(&server, "no-cursor-reply");
    server.verify();
    let journals = sb.journals();
    assert_eq!(journals.len(), 1, "{journals:?}");
    let screen = result["screen"].as_str().unwrap();
    assert!(screen.contains("Режим      ask"), "{screen}");
}

/// A clean machine opens the local setup shell. Exiting it leaves the terminal restored,
/// creates no journal, and never calls the server.
#[test]
#[ignore = "needs python3 with pyte (NAPARNIK_PTY_PYTHON); run by scripts/pty-smoke.sh"]
fn the_first_run_without_a_key_can_exit_the_wizard() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let result = sb.drive_with(&server, "no-key", false);
    let screen = result["screen"].as_str().unwrap();
    assert!(screen.contains("Добро пожаловать в Напарник!"), "{screen}");
    // Before the key is asked for: whose program it is and where the code goes.
    assert!(screen.contains("независимый клиент"), "{screen}");
    assert!(screen.contains("для обучения"), "{screen}");
    assert!(screen.contains("Введите /login"), "{screen}");
    assert_eq!(result["exit_code"], 0);
    assert!(sb.journals().is_empty());
    assert!(!screen.contains("panicked"), "{screen}");
    server.verify();
    assert!(server.received().is_empty());
}

/// The program sends phrases about agents to the model unchanged.
#[test]
#[ignore = "needs python3 with pyte (NAPARNIK_PTY_PYTHON); run by scripts/pty-smoke.sh"]
fn phrases_about_agents_reach_the_server_typed_pasted_and_recalled() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&p("/conversations")).respond(MockResponse::json(
            200,
            &json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
        )),
    );
    for n in 1..=3 {
        let (user, answer, text) = (format!("u{n}"), format!("a{n}"), format!("Ответ {n}"));
        let parent = (n > 1).then(|| format!("a{}", n - 1));
        let sse = SseBuilder::new()
            .user_echo(&user, parent.as_deref())
            .assistant_start(&answer, &user)
            .text(&answer, &text)
            .assistant_final(&answer, &user, &text, &[], "stop", None)
            .into_bytes();
        server.expect_request(
            Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
                .json_body_contains(json!({"parent_uuid": parent, "role": "user"}))
                .respond(MockResponse::sse(sse)),
        );
    }
    expect_status_budget(&server, 3);
    sb.drive(&server, "phrases");
    server.verify();
    let sent: Vec<String> = server
        .received()
        .iter()
        .filter(|r| r.path.ends_with("/messages"))
        .map(|r| r.json()["content"].as_str().unwrap().to_owned())
        .collect();
    // With the language note the engine adds to every English message.
    let pasted = "Plan and delegate the review\n\n(Reply in English.)";
    assert!(
        sent[0].ends_with("</naparnik_env>\n\nЗапусти агента, который найдёт ключ"),
        "{sent:?}"
    );
    assert_eq!(sent[1..], [pasted, pasted]);
}

/// The wheel and the keys scroll the dialogue, not the input history, and the mouse reporting is
/// switched off again on a normal exit and on SIGTERM. Nothing of it needs the server.
#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn the_wheel_scrolls_and_the_mouse_reporting_ends_with_the_program() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    for scenario in ["scroll", "scroll-sigterm"] {
        let sb = Sandbox::new();
        let server = MockServer::start();
        sb.drive(&server, scenario);
        server.verify();
    }
}

#[test]
#[ignore = "needs python3 with pyte (NAPARNIK_PTY_PYTHON); run by scripts/pty-smoke.sh"]
fn the_mouse_setting_leaves_the_mouse_to_the_terminal() {
    let sb = Sandbox::new();
    let config = sb.tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), "[tui]\nmouse = false\n").unwrap();
    let server = MockServer::start();
    sb.drive(&server, "mouse-off");
    server.verify();
}

/// The trust question of the line dialogue: the `y` at the end of a pasted text does not trust.
#[test]
#[ignore = "needs python3 with pyte (NAPARNIK_PTY_PYTHON); run by scripts/pty-smoke.sh"]
fn the_end_of_a_paste_does_not_trust_the_project_in_the_line_dialogue() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    sb.drive(&server, "line-trust");
    server.verify();
    assert!(server.received().is_empty());
}

#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn line_feeds_at_a_question_a_message_and_a_command() {
    check_line_message("line-lf", |_| "Пример".to_owned());
}

#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn editing_suspending_and_sending_a_path_as_text() {
    // A Cyrillic filename keeps the automatic reply-language note out of the message.
    check_line_message("line-edit", |sb| {
        sb.project().join("пример.png").display().to_string()
    });
}

#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn a_missing_path_can_be_sent_with_its_quotes() {
    check_line_message("line-missing", |sb| {
        format!("\"{}\"", sb.project().join("новый отчёт.png").display())
    });
}

#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn a_permission_prompt_borrows_no_text_from_the_draft() {
    line_permission("line-permission");
}

#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn refused_pastes_extend_the_existing_draft_at_the_cursor() {
    line_permission("line-pastes");
}

#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn a_draft_continues_across_the_prompt_and_returns_with_its_last_letters() {
    line_permission("line-typing");
    line_permission("line-burst");
}

#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn draft_corrections_get_a_notice_without_enter() {
    line_permission("line-correct");
}

#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn escape_after_the_draft_hint_interrupts_the_turn() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let server = approval_question();
    let echo = SseBuilder::new().tool_message("t1", "a1", "c1", "run_command", "rejected", None);
    server.expect_request(
        Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
            .json_body_contains(json!({"parent_uuid": "a1", "role": "tool", "no_generate": true}))
            .respond(MockResponse::sse(echo.into_bytes())),
    );
    Sandbox::new().drive(&server, "line-escape");
    server.verify();
    let sent = server.received();
    let closing = sent.last().unwrap().json();
    assert_eq!(closing["content"][0]["status"], "rejected");
}

fn line_permission(scenario: &str) {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let server = approval_turn();
    expect_status_budget(&server, 1);
    Sandbox::new().drive(&server, scenario);
    server.verify();
    check_approved(&server);
}

#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn a_queued_help_report_stays_above_a_wrapped_draft() {
    check_line_draft("line-help");
}

#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn rewind_shows_each_file_and_returns_the_wrapped_draft() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&p("/conversations")).respond(MockResponse::json(
            200,
            &json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
        )),
    );
    let calls = [
        ("c1", "write_file", r#"{"path":"first.txt","content":"1"}"#),
        ("c2", "write_file", r#"{"path":"last.txt","content":"2"}"#),
    ];
    let first = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .text("a1", "Готовлю файлы.\n")
        .assistant_final("a1", "u1", "Готовлю файлы.\n", &calls, "tool_calls", None);
    let last = SseBuilder::new()
        .tool_message("t1", "a1", "c1", "write_file", "ok", Some("..."))
        .tool_message("t2", "a1", "c2", "write_file", "ok", Some("..."))
        .assistant_start("a2", "t2")
        .text("a2", "Файлы готовы.")
        .assistant_final("a2", "t2", "Файлы готовы.", &[], "stop", None);
    let url = p(&format!("/conversations/{CONV}/messages"));
    server.expect_request(Expectation::post(&url).respond(slow(&first.into_bytes(), 150)));
    server.expect_request(
        Expectation::post(&url)
            .respond(MockResponse::sse(last.into_bytes()).delay(Duration::from_secs(2))),
    );
    expect_status_budget(&server, 1);
    let sb = Sandbox::new();
    sb.drive(&server, "line-rewind");
    server.verify();
    for name in ["first.txt", "last.txt"] {
        assert_eq!(std::fs::read(sb.project().join(name)).unwrap(), b"updated");
    }
}

#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn typing_keeps_the_streamed_lines_whole_above_the_draft() {
    check_line_draft("line-stream");
}

#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn the_prompt_displays_the_draft_without_another_key() {
    check_line_draft("line-draft");
}

fn check_line_draft(scenario: &str) {
    let mut reply = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1");
    let mut text = String::new();
    for i in 1..=8 {
        let start = format!("Часть {i} сло");
        reply = reply.text("a1", &start).text("a1", "ва.\n");
        text.push_str(&start);
        text.push_str("ва.\n");
    }
    reply = reply.text("a1", "Конец");
    text.push_str("Конец");
    let reply = reply.assistant_final("a1", "u1", &text, &[], "stop", None);
    line_turn(
        scenario,
        |_| "Тест".to_owned(),
        slow(&reply.into_bytes(), 140),
    );
}

fn check_line_message(scenario: &str, expected: impl FnOnce(&Sandbox) -> String) {
    let reply = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .text("a1", "Строка принята.")
        .assistant_final("a1", "u1", "Строка принята.", &[], "stop", None);
    line_turn(scenario, expected, MockResponse::sse(reply.into_bytes()));
}

fn line_turn(scenario: &str, expected: impl FnOnce(&Sandbox) -> String, reply: MockResponse) {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let sb = Sandbox::new();
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&p("/conversations")).respond(MockResponse::json(
            200,
            &json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
        )),
    );
    server.expect_request(
        Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
            .json_body_contains(json!({"role": "user", "parent_uuid": null}))
            .respond(reply),
    );
    expect_status_budget(&server, 1);
    sb.drive(&server, scenario);
    server.verify();
    let requests = server.received();
    let message = requests
        .iter()
        .find(|r| r.path.ends_with("/messages"))
        .unwrap()
        .json();
    let content = message["content"].as_str().unwrap();
    assert!(content.ends_with(&format!("</naparnik_env>\n\n{}", expected(&sb))));
}

#[test]
#[ignore = "CI only, needs python3 with pyte"]
fn ctrl_c_interrupts_a_turn_after_ctrl_d_in_the_line_dialogue() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let sb = Sandbox::new();
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&p("/conversations")).respond(MockResponse::json(
            200,
            &json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
        )),
    );
    let mut stream = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1");
    let line = "Идёт проверка.\n";
    for _ in 0..80 {
        stream = stream.text("a1", line);
    }
    let reply = stream.assistant_final("a1", "u1", &line.repeat(80), &[], "stop", None);
    server.expect_request(
        Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
            .respond(slow(&reply.into_bytes(), 120)),
    );
    let result = sb.drive(&server, "line-interrupt");
    server.verify();
    assert!(result["screen"].as_str().unwrap().contains("Прервано"));
}

/// The line dialogue at a terminal: what is typed or pasted during a turn reaches the model within
/// it and does not answer the approval question.
#[test]
#[ignore = "needs python3 with pyte (NAPARNIK_PTY_PYTHON); run by scripts/pty-smoke.sh"]
fn lines_typed_during_a_turn_reach_the_model_in_the_line_dialogue() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&p("/conversations")).respond(MockResponse::json(
            200,
            &json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
        )),
    );
    let mut first = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1");
    let mut streamed = String::new();
    for i in 1..=12 {
        let line = format!("Строка {i} ответа.\n");
        first = first.text("a1", &line);
        streamed.push_str(&line);
    }
    let calls = [("c1", "run_command", r#"{"command": "echo smoke-ok"}"#)];
    let first = first.assistant_final("a1", "u1", &streamed, &calls, "tool_calls", None);
    let echo = SseBuilder::new().tool_message("t1", "a1", "c1", "run_command", "ok", Some("..."));
    let last = SseBuilder::new()
        .user_echo("u2", Some("t1"))
        .assistant_start("a2", "u2")
        .text("a2", "Учтено.")
        .assistant_final("a2", "u2", "Учтено.", &[], "stop", None);
    for (body, response) in [
        (
            json!({"parent_uuid": null, "role": "user"}),
            slow(&first.into_bytes(), 120),
        ),
        (
            json!({"parent_uuid": "a1", "role": "tool", "no_generate": true}),
            MockResponse::sse(echo.into_bytes()),
        ),
        (
            json!({"parent_uuid": "t1", "role": "user"}),
            MockResponse::sse(last.into_bytes()),
        ),
    ] {
        server.expect_request(
            Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
                .json_body_contains(body)
                .respond(response),
        );
    }
    expect_status_budget(&server, 1);
    sb.drive(&server, "line-queue");
    server.verify();
    let sent = server.received();
    let messages: Vec<Value> = sent
        .iter()
        .filter(|r| r.path.ends_with("/messages"))
        .map(naparnik_testkit::RecordedRequest::json)
        .collect();
    assert_eq!(messages[1]["content"][0]["status"], "ok", "{messages:?}");
    let steered = messages[2]["content"].as_str().unwrap();
    assert!(
        steered.ends_with("только без тестов\n\nи коротко ответь"),
        "{steered}"
    );
}

/// `!` commands, the external editor and the history between runs; nothing reaches the server.
#[test]
#[ignore = "needs python3 with pyte (NAPARNIK_PTY_PYTHON); run by scripts/pty-smoke.sh"]
fn a_shell_command_the_external_editor_and_the_kept_history() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    sb.drive(&server, "field");
    server.verify();
    assert!(server.received().is_empty());
}
