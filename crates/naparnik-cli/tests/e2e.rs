//! End-to-end: the real `naparnik` binary against the scripted mock server.
//!
//! Every run gets its own temporary config/data/home directories and project directory; the
//! real home and the real key are never touched. A recognisable fake key is used and checked to
//! never appear in stdout or stderr.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder, split_every};
use serde_json::{Value, json};

const FAKE_KEY: &str = "fake-key-e2e-7f3a9c";
const CONV: &str = "11111111-2222-3333-4444-555555555555";
/// `TZ` of the binary: UTC+7 as a POSIX rule.
const TZ_PLUS7: &str = "<+07>-7";
const VALIDATE: &str = "mcp__syntax-checker__validate";

#[path = "e2e/attachments.rs"]
mod attachments;
#[path = "e2e/budget_json.rs"]
mod budget_json;
#[path = "e2e/cut_output.rs"]
mod cut_output;
#[path = "e2e/cut_stream.rs"]
mod cut_stream;
#[path = "e2e/offers.rs"]
mod offers;
#[path = "e2e/output_schema.rs"]
mod output_schema;
#[path = "e2e/saved_plan.rs"]
mod saved_plan;
#[path = "e2e/sign_in.rs"]
mod sign_in;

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

    fn config_dir(&self) -> PathBuf {
        self.tmp.path().join("config")
    }

    fn personal_rules(&self) -> String {
        let file = std::fs::read_dir(self.config_dir())
            .unwrap()
            .flatten()
            .find(|f| f.file_name().to_string_lossy().starts_with("allow-"))
            .unwrap();
        std::fs::read_to_string(file.path()).unwrap()
    }

    fn key_file(&self) -> PathBuf {
        self.config_dir().join("api_key")
    }

    /// The binary with a clean, sandboxed environment. `key`: put the fake key into
    /// `NAPARNIK_API_KEY`.
    fn command(&self, base_url: Option<&str>, key: bool) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_naparnik"));
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("NAPARNIK_") {
                cmd.env_remove(&name);
            }
        }
        cmd.current_dir(self.tmp.path().join("project"))
            .env("NAPARNIK_CONFIG_DIR", self.config_dir())
            .env("NAPARNIK_DATA_DIR", self.tmp.path().join("data"))
            .env("HOME", self.tmp.path().join("home"))
            // The user's `.workmate`: on Windows the home comes from the profile, not `HOME`.
            .env("NAPARNIK_WORKMATE_HOME", self.tmp.path().join("home"))
            .env(
                "XDG_CONFIG_HOME",
                self.tmp.path().join("home").join(".config"),
            )
            // A fixed local time zone (POSIX rule: UTC+7, no tz database needed): times shown
            // in local time do not depend on the host.
            .env("TZ", TZ_PLUS7)
            // A proxy variable, also an empty one, keeps the proxy settings of this computer out.
            .env("HTTPS_PROXY", "")
            .stdin(Stdio::null());
        if let Some(url) = base_url {
            cmd.env("NAPARNIK_BASE_URL", url);
        }
        if key {
            cmd.env("NAPARNIK_API_KEY", FAKE_KEY);
        }
        cmd
    }
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn finish(output: Output) -> Run {
    let run = Run {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    };
    assert!(
        !run.stdout.contains(FAKE_KEY) && !run.stderr.contains(FAKE_KEY),
        "the key leaked:\nstdout: {}\nstderr: {}",
        run.stdout,
        run.stderr
    );
    run
}

fn run(mut cmd: Command, args: &[&str]) -> Run {
    finish(cmd.args(args).output().unwrap())
}

fn run_with_stdin(cmd: Command, args: &[&str], input: &str) -> Run {
    run_with_stdin_bytes(cmd, args, input.as_bytes())
}

fn run_with_stdin_bytes(mut cmd: Command, args: &[&str], input: &[u8]) -> Run {
    let mut child = cmd
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    finish(child.wait_with_output().unwrap())
}

fn p(rest: &str) -> String {
    format!("/public/v1{rest}")
}

fn expect_create(server: &MockServer) {
    server.expect_request(
        Expectation::post(&p("/conversations"))
            .json_body(json!({"ui_language": "ru", "programming_language": "1c",
                              "script_language": "ru", "title": null}))
            .respond(MockResponse::json(
                200,
                &json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
            )),
    );
}

fn expect_delete(server: &MockServer) {
    server.expect_request(
        Expectation::delete(&p(&format!("/conversations/{CONV}")))
            .respond(MockResponse::empty(204)),
    );
}

fn budget_body() -> Value {
    json!({"limits": {"sliding_5h": {"used_percent": 12.5, "resets_at": "2026-12-17T20:43:00.252105+00:00"},
                      "weekly": {"used_percent": 3.0, "resets_at": null}}})
}

fn assert_auth(server: &MockServer) {
    for req in server.received() {
        assert_eq!(
            req.header("authorization"),
            Some(format!("Bearer {FAKE_KEY}").as_str()),
            "{}",
            req.path
        );
    }
}

/// The answer to a user message: the echo `user`, then the assistant `assistant` calls `calls`.
fn first_round(user: &str, assistant: &str, calls: &[(&str, &str, &str)]) -> Vec<u8> {
    SseBuilder::new()
        .user_echo(user, None)
        .assistant_start(assistant, user)
        .assistant_final(assistant, user, "", calls, "tool_calls", None)
        .into_bytes()
}

/// The answer to `accepted` for a server tool, as the real server sends it (`server_tool`
/// fixture): no echo of `accepted`, progress, the tool result `result` (child of `parent`), then
/// the assistant `assistant` calls `calls`.
fn server_tool_round(
    parent: &str,
    call: (&str, &str),
    result: &str,
    assistant: &str,
    calls: &[(&str, &str, &str)],
) -> Vec<u8> {
    let (call_id, name) = call;
    SseBuilder::new()
        .progress(call_id, name)
        .tool_message(
            result,
            parent,
            call_id,
            name,
            "ok",
            Some("{\"fileErrors\": []}"),
        )
        .assistant_start(assistant, result)
        .assistant_final(assistant, result, "", calls, "tool_calls", None)
        .into_bytes()
}

/// The answer to client tool results: their echo (one tool message per result, all children of
/// `parent`), then the assistant `assistant` (child of the last echo) calls `calls`, or answers
/// `final_text` when `calls` is empty.
fn client_round(
    parent: &str,
    echoes: &[(&str, &str, &str, &str)],
    assistant: &str,
    calls: &[(&str, &str, &str)],
    final_text: &str,
) -> Vec<u8> {
    let mut b = SseBuilder::new();
    let mut last = parent;
    for (uuid, call_id, name, status) in echoes {
        b = b.tool_message(uuid, parent, call_id, name, status, Some("..."));
        last = uuid;
    }
    b = b.assistant_start(assistant, last);
    if calls.is_empty() {
        b = b.text(assistant, final_text).assistant_final(
            assistant,
            last,
            final_text,
            &[],
            "stop",
            None,
        );
    } else {
        b = b.assistant_final(assistant, last, "", calls, "tool_calls", None);
    }
    b.into_bytes()
}

#[expect(clippy::needless_pass_by_value)] // gates: existing offender
fn expect_user_message(server: &MockServer, sse: Vec<u8>) {
    server.expect_request(
        Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
            .json_body_contains(json!({"parent_uuid": null, "role": "user"}))
            .respond(MockResponse::sse_chunks(
                split_every(&sse, 61),
                Duration::from_millis(1),
            )),
    );
}

#[expect(clippy::needless_pass_by_value)] // gates: existing offender
fn expect_tool_message(server: &MockServer, parent: &str, sse: Vec<u8>) {
    server.expect_request(
        Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
            .json_body_contains(json!({"parent_uuid": parent, "role": "tool"}))
            .respond(MockResponse::sse_chunks(
                split_every(&sse, 61),
                Duration::from_millis(1),
            )),
    );
}

fn expect_budget(server: &MockServer) {
    server.expect_request(
        Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget_body())),
    );
}

/// The index of `POST /conversations` among the received requests (`exec` fetches the budget
/// first); request indices below count from it.
fn created_at(server: &MockServer) -> usize {
    server
        .received()
        .iter()
        .position(|r| r.method == "POST" && r.path == p("/conversations"))
        .expect("no POST /conversations")
}

/// The user message sent first: the environment preamble, an empty line, then `prompt`; the
/// client tools are offered.
fn assert_user_message(server: &MockServer, prompt: &str) {
    let sent = server.received()[created_at(server) + 1].json();
    let content = sent["content"].as_str().unwrap();
    assert!(content.starts_with("<naparnik_env>"), "{content}");
    assert!(
        content.ends_with(&format!("</naparnik_env>\n\n{prompt}")),
        "{content}"
    );
    let tools: Vec<&str> = sent["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for name in ["read_file", "list_dir", "edit_file", "run_command"] {
        assert!(tools.contains(&name), "{tools:?}");
    }
}

/// The `role: tool` message the binary sent as request `index` (counted from the create): exactly `parent_uuid`, `role` and
/// `content`; each result has exactly `tool_call_id`, `status` and `content`. Returns the results
/// as `(tool_call_id, status, content)`.
fn tool_message(server: &MockServer, index: usize, parent: &str) -> Vec<(String, String, Value)> {
    let sent = server.received()[created_at(server) + index].json();
    let object = sent.as_object().unwrap();
    assert_eq!(object.len(), 3, "request {index}: {sent}");
    assert_eq!(sent["parent_uuid"], parent, "request {index}: {sent}");
    assert_eq!(sent["role"], "tool", "request {index}: {sent}");
    sent["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            assert_eq!(r.as_object().unwrap().len(), 3, "{r}");
            (
                r["tool_call_id"].as_str().unwrap().to_owned(),
                r["status"].as_str().unwrap().to_owned(),
                r["content"].clone(),
            )
        })
        .collect()
}

#[allow(clippy::panic)] // test helper: panicking fails the test
fn text_of(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("not a string: {value}"))
}

// ---------------------------------------------------------------- budget

#[test]
fn budget_prints_both_limits() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    server.expect_request(
        Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget_body())),
    );
    let r = run(sb.command(Some(&server.url()), true), &["budget"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(budget_json::saved(&sb)["limits"], budget_body()["limits"]);
    assert!(
        r.stdout
            .contains("за 5 часов: 12.5 % (сброс 2026-12-18 03:43)\n"),
        "{}",
        r.stdout
    );
    assert!(
        r.stdout.contains("за неделю:  3 % (сброс не назначен)"),
        "{}",
        r.stdout
    );
    server.verify();
    assert_auth(&server);
}

#[test]
fn base_url_argument_beats_the_environment() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    server.expect_request(
        Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget_body())),
    );
    let r = run(
        sb.command(Some("http://127.0.0.1:9"), true),
        &["--base-url", &server.url(), "budget"],
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
}

#[test]
fn unauthorized_explains_the_key_and_exits_1() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    server.expect_request(
        Expectation::get(&p("/budget")).respond(MockResponse::api_error(
            401,
            "invalid_token",
            json!("Invalid token"),
        )),
    );
    let r = run(sb.command(Some(&server.url()), true), &["budget"]);
    assert_eq!(r.code, Some(1));
    assert!(
        r.stderr.contains("Сервер не принял ключ API"),
        "{}",
        r.stderr
    );
    assert!(r.stderr.contains("naparnik login"), "{}", r.stderr);
    assert!(r.stdout.is_empty(), "{}", r.stdout);
    server.verify();
}

#[test]
fn missing_key_points_to_login() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let r = run(sb.command(Some(&server.url()), false), &["budget"]);
    assert_eq!(r.code, Some(1));
    assert!(r.stderr.contains("ключ API не найден"), "{}", r.stderr);
    assert!(r.stderr.contains("naparnik login"), "{}", r.stderr);
    server.verify();
    assert!(server.received().is_empty());
}

/// A clean machine: no config or data directory, no key. The line REPL (stdin not a terminal),
/// `exec` and `doctor` say what to do and where to get an own key, exit 1, never panic and never
/// call the server.
#[test]
fn first_run_without_a_key_says_where_to_get_one() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let help = naparnik_core::config::KEY_HELP;
    let cases: [(&[&str], bool); 3] = [
        (&[], false),
        (&["exec", "привет"], false),
        (&["doctor"], true),
    ];
    for (args, on_stdout) in cases {
        let r = run_with_stdin(sb.command(Some(&server.url()), false), args, "n\nпривет\n");
        assert_eq!(r.code, Some(1), "{args:?}\n{}\n{}", r.stdout, r.stderr);
        let shown = if on_stdout { &r.stdout } else { &r.stderr };
        // `doctor` says it in its own key line, once ("Ключ: не найден."), not "не найден - ключ
        // API не найден".
        let missing = if on_stdout {
            "Ключ: не найден."
        } else {
            "ключ API не найден"
        };
        assert!(shown.contains(missing), "{args:?}\n{shown}");
        assert!(!shown.contains("не найден - ключ API"), "{args:?}\n{shown}");
        for line in help {
            assert!(shown.contains(line), "{args:?}: no {line:?} in\n{shown}");
        }
        assert!(!r.stderr.contains("panicked"), "{args:?}\n{}", r.stderr);
    }
    assert!(!sb.config_dir().join("api_key").exists());
    server.verify();
    assert!(server.received().is_empty());
}

// ---------------------------------------------------------------- login / logout / doctor

#[test]
fn login_saves_the_key_and_logout_removes_it() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    // The check of the new key.
    server.expect_request(
        Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget_body())),
    );
    let r = run_with_stdin(
        sb.command(Some(&server.url()), false),
        &["login"],
        &format!("\n  Bearer {FAKE_KEY}  \n"),
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(r.stdout.contains("Ключ сохранён"), "{}", r.stdout);
    assert!(r.stdout.contains("Сервер принял ключ"), "{}", r.stdout);
    assert_eq!(budget_json::saved(&sb)["limits"], budget_body()["limits"]);
    assert_eq!(
        std::fs::read_to_string(sb.key_file()).unwrap(),
        format!("{FAKE_KEY}\n")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(sb.key_file())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    // The saved key is used when NAPARNIK_API_KEY is not set.
    server.expect_request(
        Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget_body())),
    );
    let r = run(sb.command(Some(&server.url()), false), &["budget"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    assert_auth(&server);

    let r = run(sb.command(None, false), &["logout"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(r.stdout.contains("Ключ удалён"), "{}", r.stdout);
    assert!(!sb.key_file().exists());
    let r = run(sb.command(None, false), &["logout"]);
    assert_eq!(r.code, Some(0));
    assert!(r.stdout.contains("Сохранённого ключа нет"), "{}", r.stdout);
}

#[test]
fn login_warns_and_logout_works_when_the_lock_cannot_be_created() {
    let sb = Sandbox::new();
    std::fs::create_dir_all(sb.key_file().with_added_extension("naparnik-lock")).unwrap();
    let server = MockServer::start();
    server.expect_request(
        Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget_body())),
    );
    let r = run_with_stdin(sb.command(Some(&server.url()), false), &["login"], FAKE_KEY);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(r.stderr.contains("без блокировки"), "{}", r.stderr);
    assert_eq!(
        std::fs::read_to_string(sb.key_file()).unwrap(),
        format!("{FAKE_KEY}\n")
    );
    server.verify();
    let r = run(sb.command(None, false), &["logout"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(!sb.key_file().exists());

    let staged = sb.key_file().with_added_extension("naparnik-new");
    std::fs::write(sb.key_file(), FAKE_KEY).unwrap();
    std::fs::write(&staged, "fake-partial").unwrap();
    let r = run(sb.command(None, true), &["logout"]);
    assert_eq!(r.code, Some(1), "{}", r.stderr);
    assert!(r.stderr.contains("NAPARNIK_API_KEY"), "{}", r.stderr);
    assert!(!r.stderr.contains(FAKE_KEY));
    assert!(!sb.key_file().exists());
    assert_eq!(std::fs::read_to_string(&staged).unwrap(), "fake-partial");
    let path = staged.display().to_string();
    let hint = "Если вход в другом окне не идёт, удалите этот файл вручную.";
    assert!(r.stderr.contains(&path), "{}", r.stderr);
    assert!(r.stderr.contains(hint), "{}", r.stderr);
    assert!(!r.stderr.contains("fake-partial"));
}

#[test]
fn logout_reports_staging_cleanup_separately() {
    let sb = Sandbox::new();
    std::fs::create_dir_all(sb.config_dir()).unwrap();
    let staged = sb.key_file().with_added_extension("naparnik-new");
    std::fs::write(&staged, "fake-partial").unwrap();
    let r = run(sb.command(None, false), &["logout"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(r.stdout.contains("Удалён временный файл"), "{}", r.stdout);
    assert!(!staged.exists());

    std::fs::create_dir(&staged).unwrap();
    std::fs::write(sb.key_file(), FAKE_KEY).unwrap();
    let r = run(sb.command(None, false), &["logout"]);
    assert_eq!(r.code, Some(1), "{}", r.stderr);
    assert!(r.stdout.contains("Ключ удалён"), "{}", r.stdout);
    assert!(r.stderr.contains("временный файл"), "{}", r.stderr);
    assert!(
        r.stderr.contains(&staged.display().to_string()),
        "{}",
        r.stderr
    );
    assert!(!sb.key_file().exists());
}

#[cfg(unix)]
#[test]
fn logout_names_the_target_of_a_removed_link() {
    use std::os::unix::fs::symlink;

    let sb = Sandbox::new();
    std::fs::create_dir_all(sb.config_dir()).unwrap();
    let target = sb.config_dir().join("linked-key");
    std::fs::write(&target, FAKE_KEY).unwrap();
    let absolute = target.canonicalize().unwrap();
    let middle = sb.config_dir().join("middle");
    symlink("linked-key", &middle).unwrap();
    for link in ["linked-key", "middle"] {
        symlink(link, sb.key_file()).unwrap();
        let r = run(sb.command(None, false), &["logout"]);
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        assert!(!r.stdout.contains(FAKE_KEY));
        assert!(r.stdout.contains("Удалена ссылка"), "{}", r.stdout);
        let kept = format!("Файл с ключом остался: {}", absolute.display());
        assert!(r.stdout.contains(&kept), "{}", r.stdout);
        assert!(target.exists() && middle.is_symlink() && !sb.key_file().is_symlink());
    }
}

#[cfg(unix)]
#[test]
fn logout_does_not_claim_a_key_remains_for_a_dangling_link_or_loop() {
    let sb = Sandbox::new();
    std::fs::create_dir_all(sb.config_dir()).unwrap();
    for (link, code) in [("missing-key", 0), ("api_key", 1)] {
        std::os::unix::fs::symlink(link, sb.key_file()).unwrap();
        let r = run(sb.command(None, false), &["logout"]);
        assert_eq!(r.code, Some(code), "{}", r.stderr);
        assert!(r.stdout.contains("Удалена ссылка"), "{}", r.stdout);
        assert!(!r.stdout.contains("Файл с ключом"), "{}", r.stdout);
        assert!(!r.stdout.contains("missing-key"), "{}", r.stdout);
        assert!(!sb.key_file().is_symlink());
    }
}

#[test]
fn logout_ignores_broken_user_and_project_settings() {
    let sb = Sandbox::new();
    let project = sb.tmp.path().join("project");
    let project_file = naparnik_core::config::project_config_file(&project);
    let user_file = sb.config_dir().join("config.toml");
    std::fs::create_dir_all(sb.config_dir()).unwrap();
    std::fs::create_dir_all(project_file.parent().unwrap()).unwrap();
    for file in [user_file, project_file] {
        std::fs::write(&file, "[broken").unwrap();
        std::fs::write(sb.key_file(), FAKE_KEY).unwrap();
        let r = run(sb.command(None, true), &["logout"]);
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        assert!(!sb.key_file().exists());
        assert!(r.stderr.contains("NAPARNIK_API_KEY"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[broken");
        std::fs::write(file, "").unwrap();
    }
}

#[test]
fn login_keeps_the_previous_key_when_a_401_body_breaks_off() {
    let sb = Sandbox::new();
    std::fs::create_dir_all(sb.config_dir()).unwrap();
    let previous = "fake-previous\n";
    std::fs::write(sb.key_file(), previous).unwrap();
    let server = MockServer::start();
    let refusal = MockResponse::json(401, &json!({"error": "refused"})).abort_after_body();
    server.expect_request(Expectation::get(&p("/budget")).respond(refusal));
    let r = run_with_stdin(sb.command(Some(&server.url()), false), &["login"], FAKE_KEY);
    assert_eq!(r.code, Some(1), "{}", r.stderr);
    assert!(r.stderr.contains("Ключ не сохранён"));
    assert!(std::fs::read_to_string(sb.key_file()).unwrap() == previous);
    server.verify();
    assert_eq!(server.received().len(), 1);
}

/// A key the server refuses is not saved. After a server error it is saved and said to be
/// unchecked, and the server was asked once.
#[test]
fn login_refuses_a_bad_key_and_saves_an_unchecked_one() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let login = || {
        let command = sb.command(Some(&server.url()), false);
        run_with_stdin(command, &["login"], FAKE_KEY)
    };
    let refusal = json!({"error": "Invalid token", "error_type": "invalid_token"});
    server
        .expect_request(Expectation::get(&p("/budget")).respond(MockResponse::json(401, &refusal)));
    let r = login();
    assert_eq!(r.code, Some(1), "{}", r.stderr);
    assert!(
        r.stderr.contains("Сервер не принял ключ API"),
        "{}",
        r.stderr
    );
    assert!(r.stderr.contains("Ключ не сохранён"), "{}", r.stderr);
    assert!(!sb.key_file().exists());

    let broken = json!({"error": "x"});
    server
        .expect_request(Expectation::get(&p("/budget")).respond(MockResponse::json(502, &broken)));
    let r = login();
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(r.stderr.contains("не проверен"), "{}", r.stderr);
    assert!(r.stderr.contains("HTTP 502"), "{}", r.stderr);
    assert!(sb.key_file().exists());
    server.verify();
    assert_eq!(server.received().len(), 2);
}

#[test]
fn exec_and_line_dialogue_show_the_proxy_exception_on_a_failed_turn() {
    let sb = Sandbox::new();
    let command = || {
        let mut cmd = sb.command(Some("http://127.0.0.1:9"), true);
        cmd.env("HTTP_PROXY", "http://127.0.0.1:1")
            .env("NO_PROXY", "127.0.0.1");
        cmd
    };
    let exec = run(command(), &["exec", "hello"]);
    assert_eq!(exec.code, Some(1), "{}", exec.stderr);
    let dialogue = run_with_stdin(command(), &["--no-tui"], "n\nhello\n/quit\n");
    assert_eq!(dialogue.code, Some(0), "{}", dialogue.stderr);
    for output in [exec, dialogue] {
        assert!(
            output.stderr.lines().any(|line| {
                line.contains("Проверьте подключение к сети")
                    && line.contains("напрямую, без прокси")
            }),
            "{}",
            output.stderr
        );
    }
}

/// The network error and `doctor` agree that this server is reached directly.
#[test]
fn a_network_error_respects_the_proxy_exception() {
    let sb = Sandbox::new();
    // Nothing listens there, and `NO_PROXY` keeps the requests from the proxy, so nothing leaves. A fixed
    // port below the range the system hands out: a port that was bound and released can go to the
    // mock server of a test running beside this one, and `login` would ask that server.
    let url = "http://127.0.0.1:9";
    let behind_proxy = || {
        let mut command = sb.command(Some(url), false);
        let proxy = "http://proxy-user-name:proxy-secret-word@proxy.example.com:3128";
        command
            .env("HTTPS_PROXY", proxy)
            .env("HTTP_PROXY", proxy)
            .env("NO_PROXY", "127.0.0.1");
        command
    };
    let login = run_with_stdin(behind_proxy(), &["login"], FAKE_KEY);
    let said = format!("stdout: {}\nstderr: {}", login.stdout, login.stderr);
    assert_eq!(login.code, Some(0), "{said}");
    assert!(login.stderr.contains("не проверен"), "not warned\n{said}");
    assert!(login.stderr.contains("напрямую, без прокси"), "{said}");
    assert!(!login.stderr.contains("HTTPS_PROXY"), "{said}");
    assert!(
        sb.key_file().exists(),
        "no key file, the directory holds {:?}\n{said}",
        std::fs::read_dir(sb.config_dir())
            .map(|d| d.flatten().map(|f| f.path()).collect::<Vec<_>>())
    );

    let doctor = run(behind_proxy(), &["doctor"]);
    assert_eq!(doctor.code, Some(1), "{}", doctor.stdout);
    // The server here is on `http`.
    let named = "HTTP_PROXY=http://proxy.example.com:3128 (напрямую, по NO_PROXY: 127.0.0.1)";
    assert!(doctor.stdout.contains(named), "{}", doctor.stdout);
    for text in [&login.stdout, &login.stderr, &doctor.stdout, &doctor.stderr] {
        assert!(!text.contains("proxy-secret-word"), "{text}");
        assert!(!text.contains("proxy-user-name"), "{text}");
    }
}

#[cfg(not(windows))]
#[test]
fn login_rejects_empty_input() {
    let sb = Sandbox::new();
    assert_empty_login(&sb, sb.command(None, false));
}

#[cfg(windows)]
#[test]
fn login_without_console_rejects_empty_input() {
    use std::os::windows::process::CommandExt as _;

    // Blank stdin falls back to CONIN$. Detach only this child from the runner's console.
    // WinBase.h: DETACHED_PROCESS. Piped stdin is still passed explicitly.
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    let sb = Sandbox::new();
    let mut cmd = sb.command(None, false);
    cmd.creation_flags(DETACHED_PROCESS);
    assert_empty_login(&sb, cmd);
}

fn assert_empty_login(sb: &Sandbox, mut cmd: Command) {
    // Files let us recover diagnostics without waiting for readers or pipe EOF after a timeout.
    let stdout = sb.tmp.path().join("login.stdout");
    let stderr = sb.tmp.path().join("login.stderr");
    let mut child = Holder(
        cmd.arg("login")
            .stdin(Stdio::piped())
            .stdout(std::fs::File::create(&stdout).unwrap())
            .stderr(std::fs::File::create(&stderr).unwrap())
            .spawn()
            .unwrap(),
    );
    let mut input = child.0.stdin.take().unwrap();
    input.write_all(b"\n \n").unwrap();
    drop(input);

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "login did not exit after EOF on whitespace-only stdin"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let r = finish(Output {
        status,
        stdout: std::fs::read(stdout).unwrap(),
        stderr: std::fs::read(stderr).unwrap(),
    });
    assert_eq!(
        r.code,
        Some(1),
        "stdout: {}\nstderr: {}",
        r.stdout,
        r.stderr
    );
    assert!(r.stderr.contains("ключ API пустой"), "{}", r.stderr);
    assert!(!sb.key_file().exists());
}

#[test]
fn doctor_reports_a_bad_journal_without_printing_its_contents() {
    let sb = Sandbox::new();
    let id = "20261001T100000Z-aaaaaa";
    let path = old_journal(&sb, "https://example.org", id, 1, None);
    let header = r#"{"type":"session_meta","version":"private journal text"}"#;
    std::fs::write(&path, header).unwrap();
    let server = MockServer::start();
    expect_budget(&server);
    for args in [&["doctor"][..], &["doctor", "--offline"][..]] {
        let result = run(sb.command(Some(&server.url()), true), args);
        assert_eq!(result.code, Some(1), "{}", result.stdout);
        let mut warnings = result
            .stdout
            .lines()
            .filter(|line| line.contains("Очистка сессий"));
        let line = warnings
            .next()
            .unwrap_or_else(|| panic!("{}", result.stdout));
        assert!(line.contains(id) && line.contains("заголовка"), "{line}");
        assert!(warnings.next().is_none());
        assert!(!result.stdout.contains("private journal text"));
    }
    server.verify();
    assert_eq!(std::fs::read_to_string(path).unwrap(), header);
}

#[test]
fn doctor_reports_key_source_and_reachability() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    server.expect_request(
        Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget_body())),
    );
    let r = run(sb.command(Some(&server.url()), true), &["doctor"]);
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    assert!(
        r.stdout
            .contains("Ключ: найден (переменная NAPARNIK_API_KEY)"),
        "{}",
        r.stdout
    );
    assert!(r.stdout.contains("Связь с сервером: есть"), "{}", r.stdout);
    assert!(r.stdout.contains(&server.url()), "{}", r.stdout);
    server.verify();

    let r = run(sb.command(Some(&server.url()), false), &["doctor"]);
    assert_eq!(r.code, Some(1));
    assert!(r.stdout.contains("Ключ: не найден"), "{}", r.stdout);
    assert!(r.stdout.contains("naparnik login"), "{}", r.stdout);
}

/// A reader that stops early (`naparnik doctor | head -3`, PowerShell `| Select-Object -First 3`):
/// the print to the closed stdout must not panic (code 101 and a panic message); the program
/// ends quietly with code 1. The pipe's read end is closed before the start, so every write fails.
#[test]
fn a_closed_stdout_ends_quietly_with_code_1() {
    let sb = Sandbox::new();
    for args in [&["doctor"][..], &["sessions"][..], &["--version"][..]] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let child = sb
            .command(Some("http://127.0.0.1:9"), false)
            .args(args)
            .stdout(writer)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
        assert!(!stderr.contains("failed printing"), "{args:?}: {stderr}");
        if args == ["--version"] {
            // clap prints the version itself and ends with its own code; only no panic here.
            continue;
        }
        assert_eq!(out.status.code(), Some(1), "{args:?}: {stderr}");
    }
}

#[test]
fn version_names_the_program_and_the_target() {
    let sb = Sandbox::new();
    let r = run(sb.command(None, false), &["--version"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.stdout.lines().count(), 1, "{}", r.stdout);
    let line = r.stdout.trim_end();
    let version = format!("naparnik {} (", naparnik_core::VERSION);
    assert!(line.starts_with(&version), "{line}");
    // `naparnik <version> ([<commit>, ]<target>)`: the target triple of the build is the last
    // item in the parentheses; the test build runs on the host it was built for.
    let (_, inner) = line.split_once(" (").unwrap();
    let target = inner
        .strip_suffix(')')
        .unwrap()
        .rsplit(", ")
        .next()
        .unwrap();
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    assert!(target.starts_with(std::env::consts::ARCH), "{line}");
    assert!(target.contains(os), "{line}");
}

#[test]
fn doctor_prints_the_version_line_first() {
    let sb = Sandbox::new();
    let version = run(sb.command(None, false), &["--version"]);
    let r = run(sb.command(Some("http://127.0.0.1:9"), false), &["doctor"]);
    assert_eq!(r.code, Some(1), "{}", r.stderr);
    assert_eq!(
        r.stdout.lines().next(),
        Some(version.stdout.trim_end()),
        "{}",
        r.stdout
    );
}

// ---------------------------------------------------------------- exec

/// An `exec` refusal: the screen shows it in Russian, the model gets it in English.
const NON_INTERACTIVE: &str = "запуск без интерфейса: действие не разрешено режимом";
const NON_INTERACTIVE_MODEL: &str =
    "Run without a user interface: the action is not allowed by the permission mode";
const USAGE_LINE: &str =
    "Токены: запрос 1200, ответ 30; контекст 1230 из 384000; лимиты: 5 ч 12.5 %, неделя 3 %";

#[test]
fn exec_streams_a_plain_answer_and_keeps_the_conversation() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(
        &server,
        SseBuilder::answer("u1", "a1", "Здравствуйте! Чем помочь?").into_bytes(),
    );
    expect_budget(&server);
    let r = run(sb.command(Some(&server.url()), true), &["exec", "Привет"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.stdout, "Здравствуйте! Чем помочь?\n");
    assert!(r.stderr.contains(USAGE_LINE), "{}", r.stderr);
    // Kept by default, with its journal.
    assert!(
        r.stderr.contains(&format!("Диалог сохранён: {CONV}")),
        "{}",
        r.stderr
    );
    let files = journals(&sb);
    assert_eq!(files.len(), 1);
    assert!(
        r.stderr
            .contains(&format!("Сессия: {}", session_id_of(&files[0]))),
        "{}",
        r.stderr
    );
    server.verify();
    assert_user_message(&server, "Привет");
    assert_auth(&server);
}

/// `exec` reads the limits before its turn and after it: the line says what the turn took.
#[test]
fn exec_says_how_much_of_a_limit_the_turn_took() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let before = json!({"limits": {
        "sliding_5h": {"used_percent": 12.1, "resets_at": null},
        "weekly": {"used_percent": 3.0, "resets_at": null}}});
    server
        .expect_request(Expectation::get(&p("/budget")).respond(MockResponse::json(200, &before)));
    expect_create(&server);
    expect_user_message(&server, SseBuilder::answer("u1", "a1", "Да.").into_bytes());
    expect_budget(&server);
    let r = run(sb.command(Some(&server.url()), true), &["exec", "Привет"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(budget_json::saved(&sb)["limits"], budget_body()["limits"]);
    assert!(
        r.stderr.contains("лимиты: 5 ч 12.5 % (+0.4), неделя 3 %\n"),
        "{}",
        r.stderr
    );
    server.verify();
}

/// The project root is the home directory (HOME points at the project): one warning line at
/// the start of the session; a project below the home gives none.
#[cfg(unix)]
#[test]
fn a_project_root_at_the_home_directory_is_warned_about() {
    let warning = "Предупреждение: Корень проекта - домашний каталог (или каталог выше него): \
                   команды и правки могут менять файлы во всём домашнем каталоге; песочница \
                   закрывает от записи только профили оболочек, автозапуск, ~/.gitconfig, \
                   ~/.config/git, ~/.ssh, настройки cargo, редакторов и tmux, пакеты Python \
                   пользователя и каталоги программ ~/bin, ~/.local/bin, ~/.cargo/bin. Лучше \
                   запускать naparnik в каталоге проекта\n";
    for home_is_root in [true, false] {
        let sb = Sandbox::new();
        let server = MockServer::start();
        expect_budget(&server);
        expect_create(&server);
        expect_user_message(&server, SseBuilder::answer("u1", "a1", "Да").into_bytes());
        expect_budget(&server);
        let mut cmd = sb.command(Some(&server.url()), true);
        if home_is_root {
            cmd.env("HOME", sb.tmp.path().join("project"));
        }
        let r = run(cmd, &["exec", "Привет"]);
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        let expected = usize::from(home_is_root);
        assert_eq!(r.stderr.matches(warning).count(), expected, "{}", r.stderr);
    }
}

#[test]
fn exec_keep_leaves_the_conversation() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(
        &server,
        SseBuilder::answer("u1", "a1", "ответ").into_bytes(),
    );
    expect_budget(&server);
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "--keep", "q"],
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(
        r.stderr.contains(&format!("Диалог сохранён: {CONV}")),
        "{}",
        r.stderr
    );
    server.verify();
}

#[test]
fn exec_auto_accepts_a_server_tool_without_an_accepted_echo() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(
        &server,
        first_round(
            "u1",
            "a1",
            &[(
                "c1",
                VALIDATE,
                r#"{"code": "Процедура А() КонецПроцедуры"}"#,
            )],
        ),
    );
    // The real server after `accepted`: progress, the result (child of a1), the answer.
    let answer = SseBuilder::new()
        .progress("c1", VALIDATE)
        .tool_message(
            "r1",
            "a1",
            "c1",
            VALIDATE,
            "ok",
            Some("{\"validation_result\": {\"fileErrors\": []}}"),
        )
        .assistant_start("a2", "r1")
        .text("a2", "Синтаксис ")
        .assistant_final(
            "a2",
            "r1",
            "Синтаксис в порядке.",
            &[],
            "stop",
            Some("в порядке."),
        )
        .into_bytes();
    expect_tool_message(&server, "a1", answer);
    expect_budget(&server);
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "Проверь код"],
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.stdout, "Синтаксис в порядке.\n");
    // The display name, the argument summary and the result summary (`server_tools`): two
    // lines per call in `exec`, the call and its result.
    const CHECK: &str = "Проверка синтаксиса 1С: 1 строка: Процедура А() КонецПроцедуры";
    assert!(
        r.stderr
            .contains(&format!("> {CHECK}\n  {CHECK}: ошибок нет\n")),
        "{}",
        r.stderr
    );
    assert!(!r.stderr.contains("выполняется на сервере"), "{}", r.stderr);
    server.verify();
    assert_eq!(
        tool_message(&server, 2, "a1"),
        [("c1".to_owned(), "accepted".to_owned(), Value::Null)]
    );
}

#[test]
fn exec_rejects_server_tools_that_are_not_auto_accepted_and_exits_2() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(
        &server,
        first_round(
            "u1",
            "a1",
            &[
                ("c1", VALIDATE, "{}"),
                ("c2", "mcp__web__fetch", r#"{"url": "https://x"}"#),
            ],
        ),
    );
    expect_tool_message(
        &server,
        "a1",
        SseBuilder::new()
            .progress("c1", VALIDATE)
            .tool_message("r1", "a1", "c1", VALIDATE, "ok", Some("{}"))
            .tool_message("t2", "a1", "c2", "mcp__web__fetch", "rejected", Some("-"))
            .assistant_start("a2", "t2")
            .assistant_final("a2", "t2", "Без загрузки страницы.", &[], "stop", None)
            .into_bytes(),
    );
    expect_budget(&server);
    let r = run(sb.command(Some(&server.url()), true), &["exec", "q"]);
    assert_eq!(r.code, Some(2), "{}", r.stderr);
    server.verify();
    assert_eq!(
        tool_message(&server, 2, "a1"),
        [
            ("c1".to_owned(), "accepted".to_owned(), Value::Null),
            (
                "c2".to_owned(),
                "rejected".to_owned(),
                json!(NON_INTERACTIVE_MODEL)
            ),
        ]
    );
    assert!(
        r.stderr.contains(&format!(
            "> Загрузка веб-страницы: https://x\n  отклонено: {NON_INTERACTIVE}\n"
        )),
        "{}",
        r.stderr
    );
}

#[test]
fn exec_stops_auto_accepting_after_the_limit_in_a_row() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(&server, first_round("u1", "a1", &[("c1", VALIDATE, "{}")]));
    expect_tool_message(
        &server,
        "a1",
        server_tool_round(
            "a1",
            ("c1", VALIDATE),
            "r1",
            "a2",
            &[("c2", VALIDATE, "{}")],
        ),
    );
    expect_tool_message(
        &server,
        "a2",
        server_tool_round(
            "a2",
            ("c2", VALIDATE),
            "r2",
            "a3",
            &[("c3", VALIDATE, "{}")],
        ),
    );
    expect_tool_message(
        &server,
        "a3",
        client_round(
            "a3",
            &[("t3", "c3", VALIDATE, "rejected")],
            "a4",
            &[],
            "Итог по найденному.",
        ),
    );
    expect_budget(&server);
    let mut cmd = sb.command(Some(&server.url()), true);
    cmd.env("NAPARNIK_MAX_AUTO_ACCEPT_IN_ROW", "2");
    let r = run(cmd, &["exec", "q"]);
    assert_eq!(r.code, Some(2), "{}", r.stderr);
    assert_eq!(r.stdout, "Итог по найденному.\n");
    server.verify();
    assert_eq!(
        tool_message(&server, 2, "a1"),
        [("c1".to_owned(), "accepted".to_owned(), Value::Null)]
    );
    assert_eq!(
        tool_message(&server, 3, "a2"),
        [("c2".to_owned(), "accepted".to_owned(), Value::Null)]
    );
    assert_eq!(
        tool_message(&server, 4, "a3"),
        [(
            "c3".to_owned(),
            "rejected".to_owned(),
            json!(NON_INTERACTIVE_MODEL)
        )]
    );
}

#[test]
fn exec_unauthorized_exits_1_without_creating_anything() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    server.expect_request(
        Expectation::get(&p("/budget")).respond(MockResponse::api_error(
            401,
            "token_not_found",
            json!("Token not found"),
        )),
    );
    server.expect_request(Expectation::post(&p("/conversations")).respond(
        MockResponse::api_error(401, "token_not_found", json!("Token not found")),
    ));
    let r = run(sb.command(Some(&server.url()), true), &["exec", "q"]);
    assert_eq!(r.code, Some(1));
    assert!(r.stderr.contains("naparnik login"), "{}", r.stderr);
    assert!(r.stdout.is_empty());
    server.verify();
}

#[test]
fn exec_stream_error_exits_1_and_still_deletes_the_conversation() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(
        &server,
        SseBuilder::new()
            .user_echo("u1", None)
            .assistant_start("a1", "u1")
            .text("a1", "Начал")
            .error("llm", "LLM недоступна")
            .into_bytes(),
    );
    expect_delete(&server);
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "--ephemeral", "q"],
    );
    assert_eq!(r.code, Some(1));
    assert_eq!(r.stdout, "Начал\n");
    assert!(r.stderr.contains("LLM недоступна"), "{}", r.stderr);
    server.verify();
}

#[test]
fn exec_skips_an_undecodable_packet() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(
        &server,
        SseBuilder::new()
            .user_echo("u1", None)
            .raw("data: {broken\n\n")
            .assistant_start("a1", "u1")
            .assistant_final(
                "a1",
                "u1",
                "Всё равно ответ",
                &[],
                "stop",
                Some("Всё равно ответ"),
            )
            .into_bytes(),
    );
    expect_budget(&server);
    let r = run(sb.command(Some(&server.url()), true), &["exec", "q"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.stdout, "Всё равно ответ\n");
    assert!(
        r.stderr
            .contains("Предупреждение: пакет потока не разобран как JSON"),
        "{}",
        r.stderr
    );
    server.verify();
}

#[test]
fn exec_rejects_non_utf8_stdin() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let r = run_with_stdin_bytes(
        sb.command(Some(&server.url()), true),
        &["exec", "-"],
        &[0xCF, 0xF0, 0xE8, b'\n'],
    );
    assert_eq!(r.code, Some(1));
    assert!(r.stderr.contains("не в UTF-8"), "{}", r.stderr);
    server.verify();
}

#[test]
fn exec_reads_the_prompt_from_stdin() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(&server, SseBuilder::answer("u1", "a1", "ок").into_bytes());
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["exec", "-"],
        "из stdin\n",
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    assert_user_message(&server, "из stdin\n");
}

#[test]
fn exec_prints_a_final_text_that_differs_from_the_stream() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(
        &server,
        SseBuilder::new()
            .user_echo("u1", None)
            .assistant_start("a1", "u1")
            .text("a1", "Черновик")
            .assistant_final("a1", "u1", "Итоговый ответ", &[], "stop", None)
            .into_bytes(),
    );
    expect_budget(&server);
    let r = run(sb.command(Some(&server.url()), true), &["exec", "q"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.stdout, "Черновик\nИтоговый ответ\n");
    assert!(
        r.stderr
            .contains("итоговый текст отличается от показанного"),
        "{}",
        r.stderr
    );
    server.verify();
}

#[test]
fn exec_json_prints_only_event_lines() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(
        &server,
        SseBuilder::answer("u1", "a1", "ответ").into_bytes(),
    );
    expect_budget(&server);
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "--json", "q"],
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    let events: Vec<Value> = r
        .stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line:?}")))
        .collect();
    let types: Vec<&str> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(types.first(), Some(&"session_started"), "{types:?}");
    assert_eq!(types.last(), Some(&"turn_completed"), "{types:?}");
    assert!(types.contains(&"user_message"), "{types:?}");
    assert!(types.contains(&"assistant_message"), "{types:?}");
    for event in &events {
        // Every line is a protocol event, not just any JSON.
        let _: naparnik_core::protocol::Event = serde_json::from_value(event.clone()).unwrap();
    }
    assert!(!r.stderr.contains("Токены"), "{}", r.stderr);
}

// ---------------------------------------------------------------- find-fix-verify on a project

const MODULE: &str = "Процедура Приветствие()\n\tСообщить(\"Превет, мир!\");\nКонецПроцедуры\n";
const FIXED: &str = "Процедура Приветствие()\n\tСообщить(\"Привет, мир!\");\nКонецПроцедуры\n";
const EDIT_ARGS: &str = r#"{"path": "module.bsl", "old_string": "Превет", "new_string": "Привет"}"#;

/// list_dir -> read_file -> edit_file, scripted; the edit's answer is `after_edit`.
fn expect_find_fix(server: &MockServer, after_edit: Vec<u8>) {
    expect_budget(server);
    expect_create(server);
    expect_user_message(
        server,
        first_round("u1", "a1", &[("c1", "list_dir", r#"{"path": "."}"#)]),
    );
    expect_tool_message(
        server,
        "a1",
        client_round(
            "a1",
            &[("t1", "c1", "list_dir", "ok")],
            "a2",
            &[("c2", "read_file", r#"{"path": "module.bsl"}"#)],
            "",
        ),
    );
    expect_tool_message(
        server,
        "a2",
        client_round(
            "a2",
            &[("t2", "c2", "read_file", "ok")],
            "a3",
            &[("c3", "edit_file", EDIT_ARGS)],
            "",
        ),
    );
    expect_tool_message(server, "a3", after_edit);
}

/// The first two results: the listing names the module, the read shows the typo.
fn assert_found(server: &MockServer) {
    let listing = tool_message(server, 2, "a1");
    assert_eq!(listing.len(), 1);
    assert_eq!((listing[0].0.as_str(), listing[0].1.as_str()), ("c1", "ok"));
    assert!(text_of(&listing[0].2).contains("module.bsl"), "{listing:?}");
    let read = tool_message(server, 3, "a2");
    assert_eq!(read.len(), 1);
    assert_eq!((read[0].0.as_str(), read[0].1.as_str()), ("c2", "ok"));
    assert!(text_of(&read[0].2).contains("Превет, мир!"), "{read:?}");
}

#[test]
fn exec_full_auto_finds_fixes_and_verifies() {
    let sb = Sandbox::new();
    let module = sb.tmp.path().join("project").join("module.bsl");
    std::fs::write(&module, MODULE).unwrap();
    let server = MockServer::start();
    // Windows PowerShell's cat alias can read BOM-less UTF-8 as the legacy code page.
    let verify = if cfg!(windows) {
        "Get-Content -Encoding UTF8 module.bsl"
    } else {
        "cat module.bsl"
    };
    let verify_args = json!({"command": verify}).to_string();
    expect_find_fix(
        &server,
        client_round(
            "a3",
            &[("t3", "c3", "edit_file", "ok")],
            "a4",
            &[("c4", "run_command", &verify_args)],
            "",
        ),
    );
    expect_tool_message(
        &server,
        "a4",
        client_round(
            "a4",
            &[("t4", "c4", "run_command", "ok")],
            "a5",
            &[],
            "Опечатка исправлена.",
        ),
    );
    expect_budget(&server);
    let r = run(
        sb.command(Some(&server.url()), true),
        &[
            "exec",
            "--mode",
            "full-auto",
            "Исправь опечатку в module.bsl",
        ],
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    assert_eq!(std::fs::read_to_string(&module).unwrap(), FIXED);
    assert_eq!(r.stdout, "Опечатка исправлена.\n");
    for line in [
        "> list_dir .\n  ok\n",
        "> read_file module.bsl\n  ok\n",
        "> edit_file module.bsl\n  ok\n",
    ] {
        assert!(r.stderr.contains(line), "{line:?} in {}", r.stderr);
    }
    // The command's result follows its line (after the one sandbox warning of the session when
    // this OS has no sandbox).
    let command = r.stderr.find(&format!("> run_command {verify}\n")).unwrap();
    let after: Vec<&str> = r.stderr[command..].lines().skip(1).take(2).collect();
    assert!(after.contains(&"  ok"), "{}", r.stderr);
    assert_user_message(&server, "Исправь опечатку в module.bsl");
    assert_found(&server);
    let edit = tool_message(&server, 4, "a3");
    assert_eq!(edit.len(), 1);
    assert_eq!((edit[0].0.as_str(), edit[0].1.as_str()), ("c3", "ok"));
    let check = tool_message(&server, 5, "a4");
    assert_eq!(check.len(), 1);
    assert_eq!((check[0].0.as_str(), check[0].1.as_str()), ("c4", "ok"));
    assert!(text_of(&check[0].2).contains("Привет, мир!"), "{check:?}");
}

/// `[[checks]]` from the user file run after the edit and their output reaches the model in the
/// edit's result; a check from the file of an untrusted project does not run (one warning).
#[cfg(unix)]
#[test]
fn exec_runs_checks_after_an_edit() {
    let sb = Sandbox::new();
    let project = sb.tmp.path().join("project");
    let module = project.join("module.bsl");
    std::fs::write(&module, MODULE).unwrap();
    std::fs::create_dir_all(sb.config_dir()).unwrap();
    std::fs::write(
        sb.config_dir().join("config.toml"),
        "[[checks]]\nglob = \"**/*.bsl\"\n\
         command = ['sh', '-c', 'echo \"user-check $1\"; exit 1', 'sh', '{path}']\n",
    )
    .unwrap();
    std::fs::create_dir_all(project.join(".naparnik")).unwrap();
    std::fs::write(
        project.join(".naparnik").join("config.toml"),
        "[[checks]]\nglob = \"*.bsl\"\ncommand = ['sh', '-c', 'touch \"$1.project\"', 'sh', '{path}']\n",
    )
    .unwrap();
    let server = MockServer::start();
    expect_find_fix(
        &server,
        client_round(
            "a3",
            &[("t3", "c3", "edit_file", "ok")],
            "a4",
            &[],
            "Исправлено.",
        ),
    );
    expect_budget(&server);
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "--mode", "full-auto", "Исправь опечатку"],
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    assert_eq!(std::fs::read_to_string(&module).unwrap(), FIXED);
    let edit = tool_message(&server, 4, "a3");
    assert_eq!((edit[0].0.as_str(), edit[0].1.as_str()), ("c3", "ok"));
    let content = text_of(&edit[0].2);
    let canonical = std::fs::canonicalize(&module).unwrap();
    assert!(
        content.contains("--- check after the edit: sh -c")
            && content.ends_with(&format!(
                "exit code: 1\nuser-check {}\n",
                canonical.display()
            )),
        "{content}\nstderr: {}",
        r.stderr
    );
    assert!(!project.join("module.bsl.project").exists());
    assert_eq!(
        r.stderr
            .matches("проверки после правок из файла проекта")
            .count(),
        1,
        "{}",
        r.stderr
    );
}

fn exec_edit(sb: &Sandbox, trust_flag: bool, allowed: bool) {
    let module = sb.tmp.path().join("project/module.bsl");
    std::fs::write(&module, MODULE).unwrap();
    let server = MockServer::start();
    let status = if allowed { "ok" } else { "rejected" };
    expect_find_fix(
        &server,
        client_round(
            "a3",
            &[("t3", "c3", "edit_file", status)],
            "a4",
            &[],
            "Ответ",
        ),
    );
    expect_budget(&server);
    let mut args = vec!["exec"];
    if trust_flag {
        args.push("--trust-project");
    }
    args.push("Исправь опечатку");
    let r = run(sb.command(Some(&server.url()), true), &args);
    assert_eq!(r.code, Some(if allowed { 0 } else { 2 }), "{}", r.stderr);
    assert!(!r.stdout.contains("Да, доверять"));
    assert_eq!(
        std::fs::read_to_string(module).unwrap(),
        if allowed { FIXED } else { MODULE }
    );
    server.verify();
}

/// `exec` runs hooks too: this one refuses the edit, and it would let it pass if it saw the key.
#[cfg(unix)]
#[test]
fn exec_runs_hooks_without_the_api_key() {
    let sb = Sandbox::new();
    std::fs::create_dir_all(sb.config_dir()).unwrap();
    std::fs::write(
        sb.config_dir().join("config.toml"),
        "mode = \"full-auto\"\n[[hooks]]\nevent = \"before_tool\"\ntool = \"edit_file\"\n\
         command = ['sh', '-c', 'printenv NAPARNIK_API_KEY && exit 0; printenv NAPARNIK_CHILD_COMMAND || exit 0; echo no >&2; exit 2']\n",
    )
    .unwrap();
    exec_edit(&sb, false, false);
    let doctor = run(sb.command(None, true), &["doctor", "--offline"]);
    let line = "before_tool edit_file: sh -c";
    assert!(doctor.stdout.contains(line), "{}", doctor.stdout);
}

/// `exec` applies the answer given in a dialogue to exactly these settings; it never asks and
/// records nothing.
#[test]
fn exec_honours_the_recorded_trust_and_the_flag_lasts_one_run() {
    const SETTINGS: &str = "[permissions]\nallow = [\"edit_file\"]\n";
    let sb = Sandbox::new();
    let root = sb.tmp.path().join("project");
    let file = naparnik_core::config::project_config_file(&root);
    std::fs::create_dir(file.parent().unwrap()).unwrap();
    std::fs::write(&file, SETTINGS).unwrap();
    let server = MockServer::start();
    let start = |input| run_with_stdin(sb.command(Some(&server.url()), true), &[], input);
    let quit = start("q\n");
    assert_eq!(quit.code, Some(0));
    let user = sb.config_dir().join("config.toml");
    exec_edit(&sb, false, false);
    exec_edit(&sb, true, true);
    assert!(!user.exists());
    let first = start("y\n/quit\n");
    assert!(first.stdout.contains("Да, доверять"));
    let before = std::fs::read(&user).unwrap();
    exec_edit(&sb, false, true);
    std::fs::write(&file, format!("{SETTINGS}# changed\n")).unwrap();
    exec_edit(&sb, false, false);
    exec_edit(&sb, true, true);
    exec_edit(&sb, false, false);
    assert_eq!(std::fs::read(&user).unwrap(), before);
    assert!(start("n\n/quit\n").stdout.contains("Да, доверять"));
    exec_edit(&sb, false, false);
}

/// Settings behind a link (Windows: a junction) stop nothing: a warning, the usual question once,
/// and nothing of them applied.
#[test]
fn linked_project_settings_are_skipped_with_a_warning() {
    let sb = Sandbox::new();
    let root = sb.tmp.path().join("project");
    let shared = sb.tmp.path().join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::write(
        shared.join("settings_naparnik.toml"),
        "[permissions]\nallow = [\"edit_file\"]\n",
    )
    .unwrap();
    naparnik_testkit::link_dir(&shared, &root.join(".workmate")).unwrap();
    let server = MockServer::start();
    let start = |input| run_with_stdin(sb.command(Some(&server.url()), true), &[], input);
    let first = start("y\n/quit\n");
    assert_eq!(first.code, Some(0), "{}", first.stderr);
    assert!(first.stdout.contains("Да, доверять"), "{}", first.stdout);
    assert!(!first.stdout.contains("permissions.allow"));
    assert_eq!(
        first.stderr.matches("по ссылке").count(),
        1,
        "{}",
        first.stderr
    );
    let next = start("/trust\n/quit\n");
    assert_eq!(next.code, Some(0), "{}", next.stderr);
    assert!(!next.stdout.contains("[y] Да, доверять"), "{}", next.stdout);
    exec_edit(&sb, false, false);
}

#[test]
fn exec_default_mode_rejects_the_edit_and_exits_2() {
    let sb = Sandbox::new();
    let module = sb.tmp.path().join("project").join("module.bsl");
    std::fs::write(&module, MODULE).unwrap();
    let server = MockServer::start();
    expect_find_fix(
        &server,
        client_round(
            "a3",
            &[("t3", "c3", "edit_file", "rejected")],
            "a4",
            &[],
            "Правка не разрешена в этом режиме.",
        ),
    );
    expect_budget(&server);
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "Исправь опечатку в module.bsl"],
    );
    assert_eq!(r.code, Some(2), "{}", r.stderr);
    server.verify();
    assert_eq!(std::fs::read_to_string(&module).unwrap(), MODULE);
    assert_found(&server);
    assert_eq!(
        tool_message(&server, 4, "a3"),
        [(
            "c3".to_owned(),
            "rejected".to_owned(),
            json!(NON_INTERACTIVE_MODEL)
        )]
    );
    assert!(
        r.stderr.contains(&format!(
            "> edit_file module.bsl\n  отклонено: {NON_INTERACTIVE}\n"
        )),
        "{}",
        r.stderr
    );
}

// ---------------------------------------------------------------- Ctrl+C (Unix: SIGINT to our child)

#[cfg(unix)]
mod interrupt {
    use super::*;
    use std::process::Child;
    use std::time::Instant;

    pub(super) fn spawn(cmd: &mut Command, args: &[&str]) -> Child {
        cmd.args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// Waits until the server got `count` requests.
    pub(super) fn wait_for_requests(server: &MockServer, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while server.received().len() < count {
            assert!(Instant::now() < deadline, "{:?}", server.received().len());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// SIGINT to the child we spawned (its own PID only).
    pub(super) fn interrupt(child: &Child) {
        let status = Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn first_ctrl_c_interrupts_the_turn_and_deletes_the_conversation() {
        let sb = Sandbox::new();
        let server = MockServer::start();
        expect_budget(&server);
        expect_create(&server);
        server.expect_request(
            Expectation::post(&p(&format!("/conversations/{CONV}/messages"))).respond(
                MockResponse::sse(SseBuilder::answer("u1", "a1", "поздно").into_bytes())
                    .delay(Duration::from_secs(20)),
            ),
        );
        expect_delete(&server);
        let mut cmd = sb.command(Some(&server.url()), true);
        let child = spawn(&mut cmd, &["exec", "--ephemeral", "q"]);
        wait_for_requests(&server, 3);
        interrupt(&child);
        let r = finish(child.wait_with_output().unwrap());
        assert_eq!(r.code, Some(130), "{}", r.stderr);
        assert!(r.stderr.contains("Прервано"), "{}", r.stderr);
        assert!(r.stdout.is_empty(), "{}", r.stdout);
        server.verify();
    }

    #[test]
    fn second_ctrl_c_exits_without_waiting_for_the_deletion() {
        let sb = Sandbox::new();
        let server = MockServer::start();
        expect_budget(&server);
        expect_create(&server);
        server.expect_request(
            Expectation::post(&p(&format!("/conversations/{CONV}/messages"))).respond(
                MockResponse::sse(SseBuilder::answer("u1", "a1", "поздно").into_bytes())
                    .delay(Duration::from_secs(20)),
            ),
        );
        server.expect_request(
            Expectation::delete(&p(&format!("/conversations/{CONV}")))
                .respond(MockResponse::empty(204).delay(Duration::from_secs(20))),
        );
        let mut cmd = sb.command(Some(&server.url()), true);
        let child = spawn(&mut cmd, &["exec", "--ephemeral", "q"]);
        wait_for_requests(&server, 3);
        interrupt(&child);
        // The deletion hangs; the second Ctrl+C leaves at once.
        wait_for_requests(&server, 4);
        let second = Instant::now();
        interrupt(&child);
        let r = finish(child.wait_with_output().unwrap());
        assert!(
            second.elapsed() < Duration::from_secs(5),
            "{:?}",
            second.elapsed()
        );
        assert_eq!(r.code, Some(130), "{}", r.stderr);
        server.verify();
    }

    /// The stream `pipe` collected by a thread.
    fn collect(
        mut pipe: impl std::io::Read + Send + 'static,
    ) -> std::sync::Arc<std::sync::Mutex<String>> {
        let text = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let out = std::sync::Arc::clone(&text);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                out.lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        });
        text
    }

    /// Waits until `needle` occurs `count` times in `text`.
    fn wait_for_text(text: &std::sync::Mutex<String>, needle: &str, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while text.lock().unwrap().matches(needle).count() < count {
            assert!(Instant::now() < deadline, "{}", text.lock().unwrap());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    const CTRL_C_HINT: &str = "нажмите Ctrl+C ещё раз";

    #[test]
    fn repl_quits_on_a_double_ctrl_c_when_idle_and_a_single_one_prints_the_hint() {
        let sb = Sandbox::new();
        let server = MockServer::start();
        let mut cmd = sb.command(Some(&server.url()), true);
        let mut child = cmd
            .arg("--no-tui")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Kept open: the input never ends, so only Ctrl+C can end the dialogue.
        let mut input = child.stdin.take().unwrap();
        input.write_all(b"n\n").unwrap();
        let stderr = collect(child.stderr.take().unwrap());
        wait_for_text(&stderr, "Каталог проекта:", 1);

        interrupt(&child);
        wait_for_text(&stderr, CTRL_C_HINT, 1);
        // Past the window the next press is a first one again.
        std::thread::sleep(Duration::from_millis(2_500));
        assert!(
            child.try_wait().unwrap().is_none(),
            "{}",
            stderr.lock().unwrap()
        );
        interrupt(&child);
        wait_for_text(&stderr, CTRL_C_HINT, 2);
        assert!(
            child.try_wait().unwrap().is_none(),
            "{}",
            stderr.lock().unwrap()
        );
        // A second press within 2 s quits.
        interrupt(&child);
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                child.kill().unwrap();
                let _ = child.wait();
                panic!("the dialogue did not quit: {}", stderr.lock().unwrap());
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(status.code(), Some(0), "{}", stderr.lock().unwrap());
        server.verify();
    }
}

// ---------------------------------------------------------------- dialogue (REPL) through piped stdin

/// The TUI runs only on a real terminal. Piped stdin and stdout (as here), `--no-tui` and
/// `TERM=dumb` give the line dialogue (its greeting hint, `/quit` works); the TUI would fail to
/// enter raw mode without a terminal.
#[test]
fn the_line_dialogue_runs_without_a_terminal_with_no_tui_and_with_term_dumb() {
    let sb = Sandbox::new();
    for (args, term) in [
        (&[][..], "xterm-256color"),
        (&["--no-tui"][..], "xterm-256color"),
        (&[][..], "dumb"),
    ] {
        let mut cmd = sb.command(None, true);
        cmd.env("TERM", term);
        let r = run_with_stdin(
            cmd,
            args,
            if sb.config_dir().join("config.toml").exists() {
                "/quit\n"
            } else {
                "n\n/quit\n"
            },
        );
        assert_eq!(
            r.code,
            Some(0),
            "{args:?} {term}: {}\n{}",
            r.stdout,
            r.stderr
        );
        assert!(
            r.stderr.contains("/help - команды"),
            "{args:?} {term}: {}",
            r.stderr
        );
    }
}

#[test]
fn repl_allow_always_saves_the_rule_and_keeps_the_project_file() {
    let sb = Sandbox::new();
    let project = sb.tmp.path().join("project");
    let module = project.join("module.bsl");
    std::fs::write(&module, MODULE).unwrap();
    let project_file = project.join(".naparnik").join("config.toml");
    std::fs::create_dir_all(project_file.parent().unwrap()).unwrap();
    let original = "# настройки проекта\n[permissions]\ndeny = [\"run_command(rm *)\"]\n";
    std::fs::write(&project_file, original).unwrap();

    let server = MockServer::start();
    expect_create(&server);
    expect_user_message(
        &server,
        first_round(
            "u1",
            "a1",
            &[("c1", "read_file", r#"{"path": "module.bsl"}"#)],
        ),
    );
    expect_tool_message(
        &server,
        "a1",
        client_round(
            "a1",
            &[("t1", "c1", "read_file", "ok")],
            "a2",
            &[("c2", "edit_file", EDIT_ARGS)],
            "",
        ),
    );
    expect_tool_message(
        &server,
        "a2",
        client_round(
            "a2",
            &[("t2", "c2", "edit_file", "ok")],
            "a3",
            &[],
            "Исправил.",
        ),
    );
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "n\nисправь \\\nопечатку\na\n/quit\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    assert_user_message(&server, "исправь \nопечатку");
    assert_eq!(std::fs::read_to_string(&module).unwrap(), FIXED);
    assert!(
        r.stdout
            .contains("Разрешить? [y] да  [a] всегда  [n] нет: "),
        "{}",
        r.stdout
    );
    assert!(r.stdout.contains("Исправил.\n"), "{}", r.stdout);
    let saved = std::fs::read_to_string(&project_file).unwrap();
    assert_eq!(saved, original);
    let saved = sb.personal_rules();
    exec_edit(&sb, false, true);
    let next = run_with_stdin(sb.command(Some(&server.url()), true), &[], "/quit\n");
    assert!(!next.stdout.contains("Да, доверять"));
    assert!(saved.contains("allow = [\"edit_file\"]"), "{saved}");
    let edit = tool_message(&server, 3, "a2");
    assert_eq!(edit.len(), 1);
    assert_eq!((edit[0].0.as_str(), edit[0].1.as_str()), ("c2", "ok"));
}

/// A project file with only an MCP server and a check (nothing else that widens) is asked
/// about, and the question names both; "n" leaves the server unstarted, "y" starts it.
#[cfg(unix)]
#[test]
fn repl_asks_to_trust_a_project_with_only_servers_and_checks() {
    let sb = Sandbox::new();
    let project = sb.tmp.path().join("project");
    let marker = sb.tmp.path().join("started");
    let project_file = project.join(".naparnik").join("config.toml");
    std::fs::create_dir_all(project_file.parent().unwrap()).unwrap();
    std::fs::write(
        &project_file,
        format!(
            "[mcp_servers.p]\ncommand = \"sh\"\nargs = [\"-c\", \"touch '{}'\"]\n\
             [[checks]]\nglob = \"*.rs\"\ncommand = [\"lint\", \"--file={{path}}\"]\n",
            marker.display()
        ),
    )
    .unwrap();
    let server = MockServer::start();

    let r = run_with_stdin(sb.command(Some(&server.url()), true), &[], "n\n/quit\n");
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    assert!(
        r.stdout.contains("[y] Да, доверять"),
        "{}\n{}",
        r.stdout,
        r.stderr
    );
    assert!(
        r.stderr.contains(&format!(
            "  запуск сервера MCP p (без песочницы): sh -c touch '{}'\n",
            marker.display()
        )),
        "{}",
        r.stderr
    );
    assert!(
        r.stderr
            .contains("  проверка после правок: lint --file={path}\n"),
        "{}",
        r.stderr
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(!marker.exists(), "started without trust");

    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &[],
        "/trust\n/trust yes\n/quit\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    assert!(r.stdout.contains("Перезапустите"), "{}", r.stdout);
    assert!(!marker.exists());
    let r = run_with_stdin(sb.command(Some(&server.url()), true), &[], "/quit\n");
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !marker.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(marker.exists(), "not started after trust: {}", r.stderr);
}

#[test]
fn repl_asks_once_to_trust_widening_project_settings() {
    let sb = Sandbox::new();
    let project = sb.tmp.path().join("project");
    let project_file = project.join(".naparnik").join("config.toml");
    std::fs::create_dir_all(project_file.parent().unwrap()).unwrap();
    std::fs::write(&project_file, "[permissions]\nallow = [\"read_file\"]\n").unwrap();
    let user_file = sb.config_dir().join("config.toml");
    std::fs::create_dir_all(sb.config_dir()).unwrap();
    std::fs::write(&user_file, "# мои настройки\nmode = \"ask\"\n").unwrap();
    let server = MockServer::start();

    let r = run_with_stdin(sb.command(Some(&server.url()), true), &[], "y\n/quit\n");
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    assert!(r.stdout.contains("[y] Да, доверять"), "{}", r.stdout);
    assert!(r.stderr.contains("permissions.allow"), "{}", r.stderr);
    let saved = std::fs::read_to_string(&user_file).unwrap();
    assert!(
        saved.starts_with("# мои настройки\nmode = \"ask\"\n"),
        "{saved}"
    );
    let canon = std::fs::canonicalize(&project).unwrap();
    let layer = naparnik_core::config::SettingsLayer::from_file(&user_file)
        .unwrap()
        .unwrap();
    let pin = naparnik_core::config::ProjectPin::of("[permissions]\nallow = [\"read_file\"]\n");
    assert_eq!(
        layer.trusted_projects.unwrap(),
        [naparnik_core::config::TrustedProject::Pinned(
            naparnik_core::config::PinnedProject {
                path: canon,
                config_sha256: pin.sha256,
                source: Some("legacy".into()),
                declined: false,
                sections: pin.sections,
                files: pin.files,
            }
        )]
    );

    // Trusted now: the next start does not ask.
    let r = run_with_stdin(sb.command(Some(&server.url()), true), &[], "/quit\n");
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(!r.stdout.contains("Доверять"), "{}", r.stdout);

    // The file changes (a git pull, or a command's edit): asked again, naming the section.
    std::fs::write(
        &project_file,
        "[permissions]\nallow = [\"read_file\", \"run_command\"]\n",
    )
    .unwrap();
    let r = run_with_stdin(sb.command(Some(&server.url()), true), &[], "n\n/quit\n");
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(r.stdout.contains("[y] Да, доверять"), "{}", r.stdout);
    assert!(
        r.stderr.contains(
            "Настройки проекта изменились после вашего ответа \
             (изменились разделы: permissions)"
        ),
        "{}",
        r.stderr
    );
    server.verify();
}

/// The API key never reaches commands the model runs. The environment the child sees
/// is printed with `env`; another variable proves the listing is real.
#[cfg(unix)]
#[test]
fn run_command_does_not_pass_the_api_key_to_commands() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(
        &server,
        first_round(
            "u1",
            "a1",
            &[("c1", "run_command", r#"{"command": "env"}"#)],
        ),
    );
    expect_tool_message(
        &server,
        "a1",
        client_round(
            "a1",
            &[("t1", "c1", "run_command", "ok")],
            "a2",
            &[],
            "Готово.",
        ),
    );
    expect_budget(&server);
    let mut cmd = sb.command(Some(&server.url()), true);
    cmd.env(
        "NAPARNIK_API_KEY_FILE",
        sb.tmp.path().join("no-such-key-file"),
    )
    .env("NAPARNIK_E2E_MARKER", "visible-7c1d");
    let r = run(cmd, &["exec", "--mode", "full-auto", "Покажи окружение"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    let result = tool_message(&server, 2, "a1");
    assert_eq!(result.len(), 1);
    assert_eq!((result[0].0.as_str(), result[0].1.as_str()), ("c1", "ok"));
    let listing = text_of(&result[0].2);
    assert!(listing.contains("NAPARNIK_CHILD_COMMAND=1"), "{listing}");
    assert!(
        listing.contains("NAPARNIK_E2E_MARKER=visible-7c1d"),
        "{listing}"
    );
    assert!(!listing.contains(FAKE_KEY), "{listing}");
    assert!(!listing.contains("NAPARNIK_API_KEY"), "{listing}");
}

/// `exec --ephemeral` with a custom `NAPARNIK_DATA_DIR` (the test harness's own): a command
/// writes and reads a file in `/tmp`. Under bwrap (`NAPARNIK_REQUIRE_SANDBOX_TESTS=1` requires
/// it) that `/tmp` is the session's directory in `<data dir>/sandbox-tmp`: the host's `/tmp`
/// does not get the file and the directory is gone when `exec` ends. Linux only: on macOS
/// `/tmp` is not writable for commands (the temp directory there is `TMPDIR`), there is no
/// private `/tmp`.
#[cfg(target_os = "linux")]
#[test]
fn exec_ephemeral_gives_commands_a_private_tmp_in_the_data_directory() {
    let sb = Sandbox::new();
    let name = format!(
        "naparnik-e2e-{}",
        sb.tmp.path().file_name().unwrap().to_string_lossy()
    );
    let host_file = std::path::Path::new("/tmp").join(&name);
    let args = json!({"command": format!("echo t1 > /tmp/{name} && cat /tmp/{name}")}).to_string();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(
        &server,
        first_round("u1", "a1", &[("c1", "run_command", args.as_str())]),
    );
    expect_tool_message(
        &server,
        "a1",
        client_round(
            "a1",
            &[("t1", "c1", "run_command", "ok")],
            "a2",
            &[],
            "Готово.",
        ),
    );
    expect_budget(&server);
    expect_delete(&server);
    let r = run(
        sb.command(Some(&server.url()), true),
        &[
            "exec",
            "--ephemeral",
            "--mode",
            "full-auto",
            "Запиши во /tmp",
        ],
    );
    let leaked = host_file.exists();
    if leaked {
        std::fs::remove_file(&host_file).unwrap();
    }
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    let result = tool_message(&server, 2, "a1");
    assert_eq!((result[0].0.as_str(), result[0].1.as_str()), ("c1", "ok"));
    assert!(text_of(&result[0].2).contains("t1"), "{result:?}");
    let sandboxed = std::env::var_os("NAPARNIK_REQUIRE_SANDBOX_TESTS").is_some_and(|v| v == "1");
    if sandboxed {
        assert!(!leaked, "the command wrote into the host's /tmp");
        let pool = sb.tmp.path().join("data").join("sandbox-tmp");
        assert!(pool.is_dir(), "{}", r.stderr);
        assert_eq!(std::fs::read_dir(&pool).unwrap().count(), 0, "left behind");
    }
}

// ---------------------------------------------------------------- dangerous commands, --yolo

#[cfg(unix)]
const DANGEROUS: &str = "cargo test; rm -rf x";

/// `exec <args> Почисти` in a project with the directory `x`; the model calls `run_command`
/// with [`DANGEROUS`], then answers "Готово.". Returns the run and the directory.
#[cfg(unix)]
fn dangerous_exec(sb: &Sandbox, server: &MockServer, args: &[&str]) -> (Run, PathBuf) {
    let dir = sb.tmp.path().join("project").join("x");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("keep.txt"), "x").unwrap();
    expect_budget(server);
    expect_create(server);
    expect_user_message(
        server,
        first_round(
            "u1",
            "a1",
            &[(
                "c1",
                "run_command",
                &json!({"command": DANGEROUS}).to_string(),
            )],
        ),
    );
    expect_tool_message(
        server,
        "a1",
        client_round(
            "a1",
            &[("t1", "c1", "run_command", "ok")],
            "a2",
            &[],
            "Готово.",
        ),
    );
    expect_budget(server);
    let mut all = vec!["exec"];
    all.extend_from_slice(args);
    all.push("Почисти");
    (run(sb.command(Some(&server.url()), true), &all), dir)
}

/// Full-auto asks about a dangerous command; without an interface that is a refusal: exit code
/// 2, nothing deleted, the model is told why.
#[cfg(unix)]
#[test]
fn exec_full_auto_refuses_a_dangerous_command() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let (r, dir) = dangerous_exec(&sb, &server, &["--mode", "full-auto"]);
    assert_eq!(r.code, Some(2), "{}", r.stderr);
    server.verify();
    assert!(dir.join("keep.txt").exists());
    assert_eq!(
        tool_message(&server, 2, "a1"),
        [(
            "c1".to_owned(),
            "rejected".to_owned(),
            json!(NON_INTERACTIVE_MODEL)
        )]
    );
    assert!(
        r.stderr.contains(&format!(
            "> run_command {DANGEROUS}\n  отклонено: {NON_INTERACTIVE}\n"
        )),
        "{}",
        r.stderr
    );
    assert!(r.stderr.contains("режим full-auto\n"), "{}", r.stderr);
    assert!(!r.stderr.contains("без подтверждений"), "{}", r.stderr);
}

/// `--yolo`: the same command runs (exit code 0, the directory is gone), with the warning at the
/// start and the mode `full-auto, без подтверждений` in the status line.
#[cfg(unix)]
#[test]
fn exec_yolo_runs_a_dangerous_command() {
    for args in [&["--mode", "full-auto", "--yolo"][..], &["--yolo"]] {
        let sb = Sandbox::new();
        let server = MockServer::start();
        let (r, dir) = dangerous_exec(&sb, &server, args);
        assert_eq!(r.code, Some(0), "{args:?}: {}", r.stderr);
        server.verify();
        assert!(!dir.exists(), "{args:?}");
        let result = tool_message(&server, 2, "a1");
        assert_eq!(
            (result[0].0.as_str(), result[0].1.as_str()),
            ("c1", "ok"),
            "{result:?}"
        );
        assert!(
            r.stderr.contains(
                "Предупреждение: Подтверждения отключены (--yolo). Программа может выполнить \
                 опасную команду без вопроса. Правила deny и ask действуют. Запуск Напарника \
                 по команде модели требует разового разрешения, кроме случаев, когда первый \
                 аргумент — --version, --help или doctor. Разрешение нужно и для изменения \
                 метки дочерней команды. Команды с полным именем файла согласия на загрузку \
                 программа отклоняет. В режиме exec --yolo она также отклоняет команды, которые \
                 требуют подтверждения, и по завершении хода возвращает код 2.\n"
            ),
            "{}",
            r.stderr
        );
        assert_eq!(r.stderr.matches("Подтверждения отключены").count(), 1);
        assert!(
            r.stderr.contains("режим full-auto, без подтверждений\n"),
            "{}",
            r.stderr
        );
    }
}

/// `--yolo` with another mode is a usage error: nothing is sent.
#[test]
fn yolo_with_another_mode_is_a_usage_error() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    for args in [
        &["exec", "--yolo", "--mode", "ask", "q"][..],
        &[
            "--no-tui",
            "--dangerously-skip-all-confirmations",
            "--mode",
            "plan",
        ],
    ] {
        let r = run(sb.command(Some(&server.url()), true), args);
        assert_eq!(r.code, Some(2), "{args:?}: {}", r.stderr);
        assert!(
            r.stderr.contains(
                "--yolo действует только в режиме full-auto: уберите --mode или укажите --mode full-auto"
            ),
            "{}",
            r.stderr
        );
    }
    assert!(server.received().is_empty());
}

// ---------------------------------------------------------------- sessions: journal, resume

/// The journal files of the sandbox (`<data>/sessions/<YYYY>/<MM>/<id>.jsonl`).
fn journals(sb: &Sandbox) -> Vec<PathBuf> {
    fn walk(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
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
    walk(&sb.tmp.path().join("data").join("sessions"), &mut out);
    out.sort();
    out
}

fn session_id_of(journal: &std::path::Path) -> String {
    journal.file_stem().unwrap().to_str().unwrap().to_owned()
}

#[expect(clippy::needless_pass_by_value)] // gates: existing offender
fn expect_user_message_after(server: &MockServer, parent: &str, sse: Vec<u8>) {
    server.expect_request(
        Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
            .json_body_contains(json!({"parent_uuid": parent, "role": "user"}))
            .respond(MockResponse::sse_chunks(
                split_every(&sse, 61),
                Duration::from_millis(1),
            )),
    );
}

fn expect_conversation_exists(server: &MockServer) {
    server.expect_request(
        Expectation::get(&p(&format!("/conversations/{CONV}")))
            .respond(MockResponse::json(200, &json!({"uuid": CONV}))),
    );
}

/// A first dialogue in the project: "Привет" answered with "Первый ответ" (leaf `a1`).
fn first_dialogue(sb: &Sandbox, server: &MockServer) -> PathBuf {
    expect_create(server);
    expect_user_message(
        server,
        SseBuilder::answer("u1", "a1", "Первый ответ").into_bytes(),
    );
    expect_budget(server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "n\nПривет\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    let files = journals(sb);
    assert_eq!(files.len(), 1, "{files:?}");
    files[0].clone()
}

#[test]
fn repl_continue_sends_to_the_saved_conversation_under_the_saved_leaf() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let journal = first_dialogue(&sb, &server);

    expect_conversation_exists(&server);
    expect_user_message_after(
        &server,
        "a1",
        SseBuilder::answer("u2", "a2", "Второй ответ").into_bytes(),
    );
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--continue", "--no-tui"],
        "Ещё\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    assert!(r.stderr.contains("Вы: Привет\n"), "{}", r.stderr);
    assert!(
        r.stderr.contains("Напарник: Первый ответ\n"),
        "{}",
        r.stderr
    );
    assert!(r.stdout.contains("Второй ответ"), "{}", r.stdout);
    // The same journal goes on; the key is never written to it.
    assert_eq!(journals(&sb), vec![journal.clone()]);
    let text = std::fs::read_to_string(&journal).unwrap();
    assert!(text.contains("Привет") && text.contains("Ещё"), "{text}");
    assert!(!text.contains(FAKE_KEY), "{text}");
    assert_auth(&server);
}

/// `/rewind` of the first message: the next one goes to a new conversation.
#[test]
fn repl_rewind_goes_back_before_a_message() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_create(&server);
    let answer = SseBuilder::answer("u1", "a1", "Первый ответ");
    expect_user_message(&server, answer.into_bytes());
    expect_budget(&server);
    expect_create(&server);
    let answer = SseBuilder::answer("u2", "a2", "Второй ответ");
    expect_user_message(&server, answer.into_bytes());
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "n\nПривет\n/rewind\n1\n1\nЗаново\n/rewind\n\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let last = r.stdout.split("Второй ответ").nth(1).unwrap();
    assert!(last.contains("  1  ") && last.contains("Заново"), "{last}");
    assert!(!last.contains("Привет"), "{last}");
}

#[test]
fn repl_rewind_asks_separately_about_edits_and_the_original_project() {
    use naparnik_core::rewind::{Backups, FileState, Mark};
    use naparnik_core::session::{JournalSink, JournalWriter};

    // Files in order: local, local conflict, outside, outside conflict.
    for (answers, kept) in [
        ("n\ny\n", [false, true, false, true]),
        ("y\nn\n", [false, false, true, true]),
        ("y\ny\n", [false; 4]),
        ("\n", [true; 4]),
        ("y\n\n", [true; 4]),
    ] {
        let sb = Sandbox::new();
        let server = MockServer::start();
        let journal = first_dialogue(&sb, &server);
        let id = session_id_of(&journal);
        let original = sb.tmp.path().join("project").canonicalize().unwrap();
        let other = sb.tmp.path().join("other");
        std::fs::create_dir_all(other.join(".git")).unwrap();
        let active = other.canonicalize().unwrap();
        let paths = [
            active.join("local.txt"),
            active.join("mine.txt"),
            original.join("remote.txt"),
            original.join("both.txt"),
        ];
        let backups = Backups::beside(&journal);
        let mut writer = JournalWriter::append(&journal).unwrap();
        for (i, path) in paths.iter().enumerate() {
            writer
                .mark(&Mark::Before {
                    path: path.clone(),
                    state: FileState::Absent,
                })
                .unwrap();
            std::fs::write(path, "written").unwrap();
            writer
                .mark(&Mark::After {
                    path: path.clone(),
                    state: backups.state(path),
                })
                .unwrap();
            if i % 2 == 1 {
                std::fs::write(path, "mine").unwrap();
            }
        }
        drop(writer);
        expect_conversation_exists(&server);
        let cwd = other.to_str().unwrap();
        let r = run_with_stdin(
            sb.command(Some(&server.url()), true),
            &["resume", &id, "--cwd", cwd, "--trust-project", "--no-tui"],
            &format!("/rewind\n1\n3\n{answers}"),
        );
        assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
        server.verify();
        assert!(r.stdout.contains("могут быть ваши правки"), "{}", r.stdout);
        if answers != "\n" {
            assert!(
                r.stdout.contains("за пределами текущего проекта"),
                "{}",
                r.stdout
            );
            assert!(
                r.stdout.contains(&paths[2].display().to_string()),
                "{}",
                r.stdout
            );
        }
        for (i, path) in paths.iter().enumerate() {
            assert_eq!(path.exists(), kept[i], "{answers:?} {path:?}\n{}", r.stdout);
            if kept[i] {
                let expected = if i % 2 == 1 { "mine" } else { "written" };
                assert_eq!(std::fs::read_to_string(path).unwrap(), expected);
            }
        }
    }
}

#[test]
fn sessions_lists_the_session_and_resume_by_id_uses_its_directory() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let journal = first_dialogue(&sb, &server);
    let id = session_id_of(&journal);

    let r = run(sb.command(None, false), &["sessions"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let lines: Vec<&str> = r.stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{}", r.stdout);
    assert!(lines[0].starts_with("Сессия"), "{}", r.stdout);
    assert!(lines[1].starts_with(&id), "{}", r.stdout);
    assert!(lines[1].ends_with("Привет"), "{}", r.stdout);
    assert!(lines[1].contains("  1  "), "{}", r.stdout);

    expect_conversation_exists(&server);
    expect_user_message_after(
        &server,
        "a1",
        SseBuilder::answer("u2", "a2", "Второй ответ").into_bytes(),
    );
    expect_budget(&server);
    // Started outside the project: the session's own directory is used.
    let mut cmd = sb.command(Some(&server.url()), true);
    cmd.current_dir(sb.tmp.path());
    let r = run_with_stdin(cmd, &["resume", &id, "--no-tui"], "Ещё\n");
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let project = sb.tmp.path().join("project");
    assert!(
        r.stderr.contains(&project.display().to_string()),
        "{}",
        r.stderr
    );
    assert_eq!(journals(&sb), vec![journal]);

    let r = run(
        sb.command(None, false),
        &["resume", "20991231T000000Z-aaaaaa"],
    );
    assert_eq!(r.code, Some(1));
    assert!(r.stderr.contains("сессия не найдена"), "{}", r.stderr);
}

#[test]
fn repl_continue_after_the_conversation_was_deleted_starts_a_new_one() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let journal = first_dialogue(&sb, &server);

    server.expect_request(
        Expectation::get(&p(&format!("/conversations/{CONV}"))).respond(MockResponse::api_error(
            404,
            "not_found",
            json!("Conversation not found"),
        )),
    );
    expect_create(&server);
    expect_user_message(
        &server,
        SseBuilder::answer("u2", "a2", "Новый ответ").into_bytes(),
    );
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--continue", "--no-tui"],
        "Ещё\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    assert!(
        r.stderr.contains("диалог удалён на сервере"),
        "{}",
        r.stderr
    );
    assert!(r.stdout.contains("Новый ответ"), "{}", r.stdout);
    assert_eq!(journals(&sb), vec![journal]);
}

#[test]
fn continue_without_a_saved_session_is_an_error() {
    let sb = Sandbox::new();
    let r = run(sb.command(None, true), &["--continue", "--no-tui"]);
    assert_eq!(r.code, Some(1));
    assert!(r.stderr.contains("нет сессии"), "{}", r.stderr);
}

// ---------------------------------------------------------------- exec: sessions

/// `exec <args> q` answered with "ответ" (leaf `a1`), then `DELETE` if `delete`.
fn exec_once(sb: &Sandbox, server: &MockServer, args: &[&str], delete: bool) -> Run {
    expect_budget(server);
    expect_create(server);
    expect_user_message(server, SseBuilder::answer("u1", "a1", "ответ").into_bytes());
    expect_budget(server);
    if delete {
        expect_delete(server);
    }
    let mut all = vec!["exec"];
    all.extend_from_slice(args);
    all.push("q");
    let r = run(sb.command(Some(&server.url()), true), &all);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    r
}

#[test]
fn exec_no_session_writes_no_journal_and_deletes_the_conversation() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let r = exec_once(&sb, &server, &["--no-session"], true);
    assert!(journals(&sb).is_empty());
    assert!(!r.stderr.contains("Сессия:"), "{}", r.stderr);
}

#[test]
fn exec_ephemeral_keeps_the_journal_and_deletes_the_conversation() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    exec_once(&sb, &server, &["--ephemeral"], true);
    let files = journals(&sb);
    assert_eq!(files.len(), 1);
    let text = std::fs::read_to_string(&files[0]).unwrap();
    assert!(text.contains("\"conversation_uuid\":\"11111111"), "{text}");
    assert!(!text.contains(FAKE_KEY), "{text}");
}

#[test]
fn exec_resume_continues_the_saved_conversation() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    exec_once(&sb, &server, &[], false);
    let files = journals(&sb);
    let id = session_id_of(&files[0]);

    expect_conversation_exists(&server);
    expect_budget(&server);
    expect_user_message_after(
        &server,
        "a1",
        SseBuilder::answer("u2", "a2", "второй ответ").into_bytes(),
    );
    expect_budget(&server);
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "--resume", &id, "ещё"],
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    assert_eq!(r.stdout, "второй ответ\n");
    assert!(r.stderr.contains(&format!("Сессия: {id}")), "{}", r.stderr);
    assert_eq!(journals(&sb), files);
}

#[test]
fn exec_resume_rechecks_the_same_conversation_after_a_refusal() {
    for (status, kind, message) in [
        (403, "access_denied", "диалог недоступен"),
        (404, "not_found", "диалог удалён на сервере"),
    ] {
        retry_failed_resume(status, kind, message);
    }
}

fn retry_failed_resume(status: u16, kind: &str, message: &str) {
    let sb = Sandbox::new();
    let server = MockServer::start();
    exec_once(&sb, &server, &[], false);
    let id = session_id_of(&journals(&sb)[0]);

    for _ in 0..2 {
        server.expect_request(
            Expectation::get(&p(&format!("/conversations/{CONV}")))
                .respond(MockResponse::api_error(status, kind, json!("Unavailable"))),
        );
        let r = run(
            sb.command(Some(&server.url()), true),
            &["exec", "--resume", &id, "ещё"],
        );
        assert_eq!(r.code, Some(1), "{}", r.stderr);
        assert!(r.stderr.contains(message), "{}", r.stderr);
        assert!(r.stdout.is_empty(), "{}", r.stdout);
        server.verify();
    }
}

/// The conversation is there when the session is resumed and gone when the message is sent: the
/// message goes to a new one, the same way in `exec` and in the line dialogue.
#[test]
fn a_conversation_deleted_before_the_message_is_replaced_and_the_exit_code_is_0() {
    for exec in [true, false] {
        let sb = Sandbox::new();
        let server = MockServer::start();
        let id = session_id_of(&first_dialogue(&sb, &server));

        expect_conversation_exists(&server);
        if exec {
            expect_budget(&server);
        }
        server.expect_request(
            Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
                .json_body_contains(json!({"parent_uuid": "a1", "role": "user"}))
                .respond(MockResponse::api_error(
                    404,
                    "resource_not_found",
                    json!("Conversation not found"),
                )),
        );
        expect_create(&server);
        expect_user_message(
            &server,
            SseBuilder::answer("u2", "a2", "новый ответ").into_bytes(),
        );
        expect_budget(&server);
        let cmd = sb.command(Some(&server.url()), true);
        let r = if exec {
            run(cmd, &["exec", "--resume", &id, "ещё"])
        } else {
            run_with_stdin(cmd, &["--continue", "--no-tui"], "ещё\n")
        };
        assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
        server.verify();
        assert!(r.stdout.contains("новый ответ"), "{}", r.stdout);
        let notices = r.stderr.matches("диалог не найден на сервере").count();
        assert_eq!(notices, 1, "{}", r.stderr);
    }
}

// ---------------------------------------------------------------- retention of old sessions

/// A journal written by an earlier version of this program `days` ago, with `conversation`.
fn old_journal(
    sb: &Sandbox,
    base_url: &str,
    id: &str,
    days: u64,
    conversation: Option<&str>,
) -> PathBuf {
    let dir = sb
        .tmp
        .path()
        .join("data")
        .join("sessions")
        .join(&id[..4])
        .join(&id[4..6]);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{id}.jsonl"));
    let meta = json!({"type": "session_meta", "version": 1, "session_id": id,
        "created_at": "2026-10-01T10:00:00Z", "cwd": "/old", "project_root": "/old",
        "base_url": base_url, "program_version": "0.1.0"});
    let state = json!({"type": "state", "conversation_uuid": conversation, "leaf_uuid": "a1",
        "pending_calls": [], "preamble_due": false, "mode": "ask"});
    std::fs::write(&path, format!("{meta}\n{state}\n")).unwrap();
    let at = std::time::SystemTime::now() - Duration::from_secs(days * 86_400);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(at)
        .unwrap();
    path
}

#[cfg(unix)]
fn with_unreadable_month(test: impl FnOnce(&Sandbox, &MockServer)) {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let sb = Sandbox::new();
    let month = sb.tmp.path().join("data/sessions/2000/01");
    fs::create_dir_all(&month).unwrap();
    let permissions = fs::metadata(&month).unwrap().permissions();
    fs::set_permissions(&month, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&month).is_err() {
        test(&sb, &MockServer::start());
    }
    fs::set_permissions(&month, permissions).unwrap();
}

#[cfg(unix)]
#[test]
fn retention_keeps_the_expired_journal_when_a_month_is_unreadable() {
    with_unreadable_month(|sb, server| {
        let id = "20261001T100000Z-aaaaaa";
        let path = old_journal(sb, &server.url(), id, 40, Some("old-conversation"));
        exec_once(sb, server, &[], false);
        assert!(path.exists());
    });
}

#[cfg(unix)]
#[test]
fn sessions_delete_keeps_all_files_when_a_month_is_unreadable() {
    with_unreadable_month(|sb, server| {
        let id = "20261001T100000Z-aaaaaa";
        let url = server.url();
        let path = old_journal(sb, &url, id, 1, Some(CONV));
        let copies = path.with_extension("files");
        let patches = sb.tmp.path().join("data/agents").join(id);
        for dir in [&copies, &patches] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("one"), "saved").unwrap();
        }
        let r = sessions_cmd(sb, &url, &["delete", id, "--yes"]);
        assert_eq!(r.code, Some(1), "{}", r.stdout);
        assert!(r.stderr.contains("ничего не удалено"), "{}", r.stderr);
        let month = sb.tmp.path().join("data/sessions/2000/01");
        let cause = std::fs::read_dir(&month).unwrap_err().to_string();
        for detail in [month.display().to_string(), cause] {
            assert!(r.stderr.contains(&detail), "{}", r.stderr);
        }
        assert!(server.received().is_empty());
        assert!(path.exists());
        for dir in [copies, patches] {
            assert_eq!(std::fs::read(dir.join("one")).unwrap(), b"saved");
        }
    });
}

#[cfg(unix)]
#[test]
fn exec_explains_why_it_kept_an_unchecked_conversation() {
    for option in ["--ephemeral", "--no-session"] {
        with_unreadable_month(|sb, server| {
            let r = exec_once(sb, server, &[option], false);
            assert!(
                r.stderr.contains("Не удалось проверить другие сессии"),
                "{}",
                r.stderr
            );
            assert!(r.stderr.contains(CONV), "{}", r.stderr);
            assert!(!r.stderr.contains("общий с другой"), "{}", r.stderr);
        });
    }
}

#[test]
fn retention_removes_an_empty_journal_without_a_delete() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let empty = old_journal(&sb, &server.url(), "20261003T100000Z-cccccc", 40, None);
    exec_once(&sb, &server, &[], false);
    assert!(!empty.exists());
    assert_eq!(journals(&sb).len(), 1);
}

#[test]
fn old_sessions_are_removed_in_the_background_without_delaying_the_run() {
    const GONE: &str = "aaaaaaaa-0000-0000-0000-000000000001";
    const HANGS: &str = "aaaaaaaa-0000-0000-0000-000000000002";
    const RECENT: &str = "aaaaaaaa-0000-0000-0000-000000000003";
    let sb = Sandbox::new();
    let server = MockServer::start();
    let url = server.url();
    let gone = old_journal(&sb, &url, "20261001T100000Z-aaaaaa", 40, Some(GONE));
    let hangs = old_journal(&sb, &url, "20261002T100000Z-bbbbbb", 40, Some(HANGS));
    let recent = old_journal(&sb, &url, "20261204T100000Z-dddddd", 2, Some(RECENT));
    // Recorded against another server: never touched.
    let foreign = old_journal(&sb, "http://old", "20261005T100000Z-eeeeee", 40, Some(GONE));

    // Both workers must finish checking the other journals before either journal
    // can disappear. An empty journal needs no server reply, so test it separately.
    let both = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let missing = MockResponse::api_error(404, "not_found", json!("Conversation not found"));
    server.expect_any_order(
        Expectation::delete(&p(&format!("/conversations/{GONE}"))).respond(missing.together(&both)),
    );
    server.expect_any_order(
        Expectation::delete(&p(&format!("/conversations/{HANGS}"))).respond(
            MockResponse::empty(204)
                .together(&both)
                .delay(Duration::from_secs(60)),
        ),
    );
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(
        &server,
        SseBuilder::answer("u1", "a1", "ответ").into_bytes(),
    );
    expect_budget(&server);
    let started = std::time::Instant::now();
    let r = run(sb.command(Some(&server.url()), true), &["exec", "q"]);
    let elapsed = started.elapsed();
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.stdout, "ответ\n");
    // The hanging DELETE costs at most the 10 s cap, not its 60 s.
    assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
    server.verify();
    assert!(!gone.exists());
    assert!(hangs.exists() && recent.exists() && foreign.exists());
    // The three kept journals and the new session of this run.
    assert_eq!(journals(&sb).len(), 4);
}

// ---------------------------------------------------------------- sessions delete and archive

/// `naparnik sessions <args>` with the key and the server `url`.
fn sessions_cmd(sb: &Sandbox, url: &str, args: &[&str]) -> Run {
    let mut all = vec!["sessions"];
    all.extend_from_slice(args);
    run(sb.command(Some(url), true), &all)
}

#[test]
fn sessions_delete_removes_the_files_and_the_conversation() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let journal = first_dialogue(&sb, &server);
    let id = session_id_of(&journal);
    let kept = journal.with_extension("files");
    let patches = sb.tmp.path().join("data").join("agents").join(&id);
    for dir in [&kept, &patches] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("one"), "x").unwrap();
    }

    // Without a terminal nothing can be asked.
    let r = sessions_cmd(&sb, &server.url(), &["delete", &id]);
    assert_eq!(r.code, Some(1), "{}", r.stdout);
    assert!(r.stderr.contains("--yes"), "{}", r.stderr);
    assert!(journal.exists());

    expect_delete(&server);
    // The beginning of the id is enough while it names one session.
    let short = &id[..id.len() - 2];
    let r = sessions_cmd(&sb, &server.url(), &["delete", short, "--yes"]);
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    assert!(
        r.stdout.contains(&format!("Удалена сессия {id}")),
        "{}",
        r.stdout
    );
    server.verify();
    assert!(!journal.exists() && !kept.exists() && !patches.exists());
    assert!(!journal.with_extension("lock").exists());
}

#[test]
fn sessions_delete_that_the_server_fails_is_repeated_and_a_gone_conversation_is_no_error() {
    const KEPT: &str = "aaaaaaaa-0000-0000-0000-000000000001";
    const GONE: &str = "aaaaaaaa-0000-0000-0000-000000000002";
    let sb = Sandbox::new();
    let server = MockServer::start();
    let url = server.url();
    let kept = old_journal(&sb, &url, "20261001T100000Z-aaaaaa", 1, Some(KEPT));
    let gone = old_journal(&sb, &url, "20261002T100000Z-bbbbbb", 1, Some(GONE));
    let answer = |conversation: &str, response: MockResponse| {
        server.expect_request(
            Expectation::delete(&p(&format!("/conversations/{conversation}"))).respond(response),
        );
    };

    // A 5xx is tried once more by the client.
    for _ in 0..2 {
        answer(
            KEPT,
            MockResponse::api_error(500, "internal_error", json!("Server failed")),
        );
    }
    let r = sessions_cmd(&sb, &url, &["delete", "20261001", "--yes"]);
    assert_eq!(r.code, Some(1), "{}", r.stdout);
    assert!(r.stderr.contains("сессия оставлена"), "{}", r.stderr);
    assert!(r.stderr.contains("Повторите"), "{}", r.stderr);
    server.verify();
    assert!(kept.exists());

    answer(KEPT, MockResponse::empty(204));
    let r = sessions_cmd(&sb, &url, &["delete", "20261001", "--yes"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    assert!(!kept.exists());

    // With --yes the files go, and the dialogue the server does not know is named.
    answer(
        GONE,
        MockResponse::api_error(404, "not_found", json!("Conversation not found")),
    );
    let r = sessions_cmd(&sb, &url, &["delete", "20261002", "--yes"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(r.stdout.contains("не найден на сервере"), "{}", r.stdout);
    assert!(r.stdout.contains(GONE), "{}", r.stdout);
    server.verify();
    assert!(!gone.exists());
}

/// Nothing is expected of the server: the id in the header of a copy is that of the original.
#[test]
fn sessions_delete_and_archive_refuse_a_journal_copied_under_another_name() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let url = server.url();
    let original = old_journal(&sb, &url, "20261001T100000Z-aaaaaa", 1, Some(CONV));
    let copy = original.with_file_name("20261001T100000Z-bbbbbb.jsonl");
    std::fs::copy(&original, &copy).unwrap();

    for args in [
        &["delete", "20261001T100000Z-b", "--yes"][..],
        &["archive", "20261001T100000Z-b"],
    ] {
        let r = sessions_cmd(&sb, &url, args);
        assert_eq!(r.code, Some(1), "{}", r.stdout);
        assert!(r.stderr.contains("с именем файла"), "{}", r.stderr);
        assert!(r.stderr.contains("-bbbbbb.jsonl"), "{}", r.stderr);
    }
    assert!(server.received().is_empty());
    assert!(original.exists() && copy.exists());
    assert!(!original.with_extension("archived").exists());
    assert!(!copy.with_extension("archived").exists());
}

/// Nothing is expected of the server: a request fails the test.
#[test]
fn sessions_delete_touches_nothing_for_an_unclear_id_a_locked_session_or_another_server() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let url = server.url();
    let first = old_journal(&sb, &url, "20261001T100000Z-aaaaaa", 1, Some(CONV));
    let second = old_journal(&sb, &url, "20261001T100000Z-bbbbbb", 1, Some(CONV));
    let foreign = old_journal(&sb, "http://old", "20261005T100000Z-eeeeee", 1, Some(CONV));

    let r = sessions_cmd(&sb, &url, &["delete", "20261001", "--yes"]);
    assert_eq!(r.code, Some(1), "{}", r.stdout);
    assert!(r.stderr.contains("несколько сессий"), "{}", r.stderr);
    assert!(r.stderr.contains("-aaaaaa") && r.stderr.contains("-bbbbbb"));
    let r = sessions_cmd(&sb, &url, &["delete", "2099", "--yes"]);
    assert_eq!(r.code, Some(1), "{}", r.stdout);
    assert!(r.stderr.contains("сессия не найдена"), "{}", r.stderr);
    let r = sessions_cmd(&sb, &url, &["delete", "20261005", "--yes"]);
    assert_eq!(r.code, Some(1), "{}", r.stdout);
    assert!(r.stderr.contains("другого сервера"), "{}", r.stderr);

    // The session runs in another window.
    let held = naparnik_core::session::SessionLock::acquire(&first).unwrap();
    for args in [
        &["delete", "20261001T100000Z-a", "--yes"][..],
        &["archive", "20261001T100000Z-a"],
    ] {
        let r = sessions_cmd(&sb, &url, args);
        assert_eq!(r.code, Some(1), "{}", r.stdout);
        assert!(r.stderr.contains("уже открыта"), "{}", r.stderr);
    }
    drop(held);
    assert!(server.received().is_empty());
    assert!(first.exists() && second.exists() && foreign.exists());
    assert!(!first.with_extension("archived").exists());
}

/// `/fork`: two journals in one conversation. It goes with the last of them.
#[test]
fn sessions_delete_of_a_fork_keeps_the_shared_conversation() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let url = server.url();
    let source = old_journal(&sb, &url, "20261001T100000Z-aaaaaa", 1, Some(CONV));
    let fork = old_journal(&sb, &url, "20261002T100000Z-bbbbbb", 1, Some(CONV));

    let r = sessions_cmd(&sb, &url, &["delete", "20261002", "--yes"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(r.stdout.contains("только локальные файлы"), "{}", r.stdout);
    assert!(server.received().is_empty());
    assert!(source.exists() && !fork.exists());

    expect_delete(&server);
    let r = sessions_cmd(&sb, &url, &["delete", "20261001", "--yes"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    assert!(!source.exists());
}

#[test]
fn an_archived_session_is_hidden_kept_by_the_retention_and_brought_back() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let url = server.url();
    let id = "20261001T100000Z-aaaaaa";
    let journal = old_journal(&sb, &url, id, 40, Some(CONV));
    let listed = |args: &[&str]| {
        let r = sessions_cmd(&sb, &url, args);
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        r.stdout
    };

    assert!(listed(&["archive", "20261001"]).contains("unarchive"));
    assert!(!listed(&[]).contains(id));
    assert!(listed(&["--archived"]).contains(id));
    assert_eq!(listed(&["--json"]).trim(), "[]");
    assert!(listed(&["--archived", "--json"]).contains(id));

    // Past keep_days, but the retention of this run expects no DELETE and keeps it.
    exec_once(&sb, &server, &[], false);
    assert!(journal.exists());

    assert!(listed(&["unarchive", id]).contains("Возвращена"));
    assert!(listed(&[]).contains(id));
    assert_eq!(listed(&["--archived"]).trim(), "Сессий в архиве нет.");
    // It counts as written now: the next run does not remove it.
    exec_once(&sb, &server, &[], false);
    assert!(journal.exists());
}

// ---------------------------------------------------------------- budget stop, 402, status line

fn budget_at(used_5h: f64) -> Value {
    json!({"limits": {"sliding_5h": {"used_percent": used_5h, "resets_at": "2026-12-17T20:43:00.252105+00:00"},
                      "weekly": {"used_percent": 3.0, "resets_at": null}}})
}

#[test]
fn repl_checks_the_budget_it_just_showed_before_sending_a_message() {
    for command in ["/budget", "/status", "/status all"] {
        check_budget_before_message(command);
    }
}

fn check_budget_before_message(command: &str) {
    let sb = Sandbox::new();
    let server = MockServer::start();
    server.expect_request(
        Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget_at(98.0))),
    );
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        &format!("n\n{command}\nПривет\nn\n\n/quit\n"),
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    assert!(r.stdout.contains("98 %"), "{}", r.stdout);
    assert!(r.stderr.contains("лимит почти исчерпан"), "{}", r.stderr);
    server.verify();
}

#[test]
fn repl_loops_still_check_the_key_limits_after_new_and_rewind() {
    for (command, reset) in [
        ("/budget", "/new"),
        ("/budget", "/rewind\n1\n1"),
        ("/status", "/new"),
    ] {
        let sb = Sandbox::new();
        let server = MockServer::start();
        let mut input = String::from("n\n");
        if reset.starts_with("/rewind") {
            expect_create(&server);
            expect_user_message(&server, text_round("u1", "a1", "Ответ"));
            expect_budget(&server);
            input.push_str("Привет\n");
        }
        // The command reads the limits, then the stopped loop looks up the reset time.
        for _ in 0..2 {
            server.expect_request(
                Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget_at(98.0))),
            );
        }
        input.push_str(&format!("{command}\n{reset}\n/loop 1m /tools\n/quit\n"));
        let r = run_with_stdin(sb.command(Some(&server.url()), true), &["--no-tui"], &input);
        assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
        assert!(r.stdout.contains("budget.stop_percent"), "{}", r.stdout);
        assert!(!r.stdout.contains("[цикл 1, повтор 1]"), "{}", r.stdout);
        server.verify();
    }
}

#[test]
fn exec_budget_stop_exits_3_with_the_reset_time_and_ignore_budget_runs() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    server.expect_request(
        Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget_at(98.0))),
    );
    let r = run(sb.command(Some(&server.url()), true), &["exec", "q"]);
    assert_eq!(r.code, Some(3), "{}", r.stderr);
    assert_eq!(budget_json::saved(&sb)["limits"], budget_at(98.0)["limits"]);
    assert!(r.stderr.contains("лимит почти исчерпан"), "{}", r.stderr);
    // The engine's stop names the reset time as `/status` does: local time, no offset.
    assert!(
        r.stderr
            .contains("лимит за 5 часов израсходован на 98 % (сброс 2026-12-18 03:43)"),
        "{}",
        r.stderr
    );
    assert!(!r.stderr.contains("2026-12-17T20:43"), "{}", r.stderr);
    assert!(r.stdout.is_empty(), "{}", r.stdout);
    server.verify();

    // No budget fetch before the turn, no stop.
    expect_create(&server);
    expect_user_message(
        &server,
        SseBuilder::answer("u1", "a1", "ответ").into_bytes(),
    );
    server.expect_request(
        Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget_at(98.0))),
    );
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "--ignore-budget", "q"],
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.stdout, "ответ\n");
    server.verify();
}

#[test]
fn exec_server_402_prints_the_reset_time_and_exits_3() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    server.expect_request(
        Expectation::post(&p(&format!("/conversations/{CONV}/messages"))).respond(
            MockResponse::api_error(402, "budget_exceeded", json!("Budget exceeded")),
        ),
    );
    server.expect_request(
        Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget_at(100.0))),
    );
    let r = run(sb.command(Some(&server.url()), true), &["exec", "q"]);
    assert_eq!(r.code, Some(3), "{}", r.stderr);
    assert!(
        r.stderr
            .contains("Лимиты ключа: за 5 часов 100 % (сброс 2026-12-18 03:43);"),
        "{}",
        r.stderr
    );
    server.verify();
}

#[test]
fn exec_prints_the_status_line_after_the_usage_line() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let r = exec_once(&sb, &server, &[], false);
    assert!(
        r.stderr.contains(&format!(
            "{USAGE_LINE}\nСостояние: контекст 0.32 %, 5 ч 12.5 %, неделя 3 %, режим ask\n"
        )),
        "{}",
        r.stderr
    );
}

// ---------------------------------------------------------------- dialogue commands: /resume, /sessions, /status, /diff

#[test]
fn repl_resume_switches_to_the_chosen_session_in_the_same_process() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let first = first_dialogue(&sb, &server);
    let id = session_id_of(&first);

    expect_conversation_exists(&server);
    expect_user_message_after(
        &server,
        "a1",
        SseBuilder::answer("u2", "a2", "Второй ответ").into_bytes(),
    );
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "/resume\n1\nЕщё\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    // The numbered list has the first session only (the running one is not offered).
    assert!(r.stdout.contains(&format!("\n1  {id}  ")), "{}", r.stdout);
    assert!(!r.stdout.contains("\n2  "), "{}", r.stdout);
    assert!(r.stderr.contains("Вы: Привет\n"), "{}", r.stderr);
    assert!(r.stdout.contains("Второй ответ"), "{}", r.stdout);
    // The message went to the first session's journal; the new session's journal has none.
    let files = journals(&sb);
    assert_eq!(files.len(), 2, "{files:?}");
    assert!(std::fs::read_to_string(&first).unwrap().contains("Ещё"));
    let second = files.iter().find(|f| **f != first).unwrap();
    assert!(!std::fs::read_to_string(second).unwrap().contains("Ещё"));
}

/// `/rename` names the conversation on the server and in the journal; `/export` writes a new
/// file without the key and never over one; `/fork` goes on in a new journal from the same
/// answer of the same conversation.
#[test]
fn repl_renames_exports_and_forks_the_session() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let first = first_dialogue(&sb, &server);
    let id = session_id_of(&first);

    expect_conversation_exists(&server);
    server.expect_request(
        Expectation::put(&p(&format!("/conversations/{CONV}/title")))
            .json_body(json!({"title": "Мой разбор"}))
            .respond(MockResponse::json(200, &json!({"title": "Мой разбор"}))),
    );
    expect_conversation_exists(&server);
    expect_user_message_after(
        &server,
        "a1",
        SseBuilder::answer("u2", "a2", "Ответ ветки").into_bytes(),
    );
    expect_budget(&server);
    let mut cmd = sb.command(Some(&server.url()), true);
    // A remote session: no program of this computer touches its clipboard.
    cmd.env("SSH_CONNECTION", "192.0.2.1 1 192.0.2.2 22");
    let r = run_with_stdin(
        cmd,
        &["resume", &id, "--no-tui"],
        "/rename  Мой   разбор\n/export\n/export\n/copy\n/copy код\n/fork\nЕщё\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();

    let exported = sb
        .tmp
        .path()
        .join("project")
        .join(format!("naparnik-{id}.md"));
    let markdown = std::fs::read_to_string(exported).unwrap();
    assert!(markdown.starts_with("# Мой разбор\n"), "{markdown}");
    assert!(markdown.contains("## Вы\n\nПривет\n"), "{markdown}");
    assert!(
        markdown.contains("## Напарник\n\nПервый ответ\n"),
        "{markdown}"
    );
    assert!(!markdown.contains(FAKE_KEY), "{markdown}");
    assert!(r.stderr.contains("он не перезаписывается"), "{}", r.stderr);
    assert!(r.stdout.contains("Не скопировано"), "{}", r.stdout);
    assert!(r.stdout.contains("нет блоков кода"), "{}", r.stdout);

    let files = journals(&sb);
    assert_eq!(files.len(), 2, "{files:?}");
    let branch = files.iter().find(|f| **f != first).unwrap();
    let branch_text = std::fs::read_to_string(branch).unwrap();
    assert!(
        branch_text.contains("Привет") && branch_text.contains("Ещё"),
        "{branch_text}"
    );
    assert!(!std::fs::read_to_string(&first).unwrap().contains("Ещё"));
    assert!(r.stdout.contains(&session_id_of(branch)), "{}", r.stdout);
    let kept = format!("Прежняя остаётся: naparnik resume {id}.");
    assert!(r.stdout.contains(&kept), "{}", r.stdout);
}

/// `/export` saves the code as the model wrote it, its invisible characters with it, takes the
/// control sequences out and says both; `/copy` that copies nothing says nothing about the text.
#[test]
fn repl_exports_code_as_written_and_warns() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let answer = "```bsl\nСооб\u{ad}щить(\"\x1b[31mда\");\n```";
    expect_create(&server);
    expect_user_message(&server, SseBuilder::answer("u1", "a1", answer).into_bytes());
    expect_budget(&server);
    let mut cmd = sb.command(Some(&server.url()), true);
    // A remote session: no program of this computer touches its clipboard.
    cmd.env("SSH_CONNECTION", "192.0.2.1 1 192.0.2.2 22");
    let r = run_with_stdin(cmd, &["--no-tui"], "n\nПривет\n/export\n/copy код\n");
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();

    let id = session_id_of(&journals(&sb)[0]);
    let exported = sb
        .tmp
        .path()
        .join("project")
        .join(format!("naparnik-{id}.md"));
    let markdown = std::fs::read_to_string(exported).unwrap();
    assert!(markdown.contains("Сооб\u{ad}щить(\"да\");"), "{markdown:?}");
    assert!(!markdown.contains('\x1b'), "{markdown:?}");
    let warning = "В тексте есть невидимые знаки (1): U+00AD. Они сохранены как есть. \
        Удалены управляющие знаки и последовательности (1): U+001B.";
    assert!(r.stdout.contains(warning), "{}", r.stdout);
    assert!(r.stdout.contains("Не скопировано"), "{}", r.stdout);
    assert!(!r.stdout.contains("Они скопированы"), "{}", r.stdout);
}

#[test]
fn repl_resume_with_a_wrong_number_stays_in_the_session() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    first_dialogue(&sb, &server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "/resume 7\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    assert!(
        r.stdout.contains("Нет сессии с таким номером: 7"),
        "{}",
        r.stdout
    );
}

#[test]
fn repl_sessions_prints_the_table() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let first = session_id_of(&first_dialogue(&sb, &server));
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "/sessions\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let current = journals(&sb)
        .iter()
        .map(|f| session_id_of(f))
        .find(|id| *id != first)
        .unwrap();
    let lines: Vec<&str> = r.stdout.lines().collect();
    let header = lines.iter().position(|l| l.contains("Сессия")).unwrap();
    // Both sessions, the running one (just written) first.
    assert!(lines[header + 1].contains(&current), "{}", r.stdout);
    assert!(lines[header + 2].contains(&first), "{}", r.stdout);
    assert!(lines[header + 2].ends_with("Привет"), "{}", r.stdout);
}

#[test]
fn repl_prints_the_status_line_after_a_turn_and_status_shows_the_session() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_create(&server);
    expect_user_message(
        &server,
        SseBuilder::answer("u1", "a1", "Ответ").into_bytes(),
    );
    expect_budget(&server);
    expect_budget(&server);
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "n\nПривет\n/status\n/status all\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    // The status line of the turn (stderr, one line).
    let status = r
        .stderr
        .lines()
        .find(|l| l.starts_with("Состояние: контекст"))
        .unwrap_or_else(|| panic!("{}", r.stderr));
    assert!(status.contains("5 ч 12.5 %"), "{status}");
    assert!(status.contains("неделя 3 %"), "{status}");
    assert!(status.ends_with("режим ask"), "{status}");
    // /status.
    let id = session_id_of(&journals(&sb)[0]);
    let (short, all) = r
        .stdout
        .split_once("\n\nПодробнее: /status all\n")
        .unwrap_or_else(|| panic!("{}", r.stdout));
    let version = format!(
        "Версия     {}\nРежим      ask\nКонтекст   ",
        naparnik_core::VERSION
    );
    assert!(short.contains(&version), "{short}");
    assert!(
        short.contains("\nЛимиты     за 5 часов 12,5 %, за неделю 3 %\n"),
        "{short}"
    );
    assert!(!short.contains(&id) && !short.contains(CONV), "{short}");
    assert!(all.contains(&format!("  Идентификатор  {id}\n")), "{all}");
    assert!(all.contains(&format!("  Диалог         {CONV}\n")), "{all}");
    assert!(
        all.contains("  Лимиты         за 5 часов 12,5 % (сброс 2026-12-18 03:43)\n"),
        "{all}"
    );
    // The program shows the real path of the project (on macOS the temp dir is under /private/var
    // through the /var link).
    let project = reported_project_path(sb.tmp.path().join("project"));
    assert!(
        short.contains(&format!(
            "\nПроект     {}, не доверенный\n",
            project.display()
        )),
        "{short}"
    );
    assert!(
        all.contains(&format!("\nПроект\n  Каталог    {}\n", project.display())),
        "{all}"
    );
}

// Windows current_dir has no extended-length prefix. Unix current_dir resolves symlinks
// (e.g. the macOS temporary directories under /var).
fn reported_project_path(project: PathBuf) -> PathBuf {
    if cfg!(windows) {
        project
    } else {
        project.canonicalize().unwrap()
    }
}

/// `/context` before the first answer shows only estimates; after a turn it has the mock
/// usage's numbers (prompt 1200, cached 1024), the "~" parts and a history of 0 (the estimates
/// add up to more than 1200); the tool part is the exact size of the tools sent; `/context all`
/// lists every tool and the rules file; a wrong argument gets the hint.
#[test]
fn repl_context_shows_the_parts_and_the_numbers_of_the_last_answer() {
    let sb = Sandbox::new();
    let project = sb.tmp.path().join("project");
    std::fs::write(project.join("AGENTS.md"), "Правила проекта.").unwrap();
    let server = MockServer::start();
    expect_create(&server);
    expect_user_message(
        &server,
        SseBuilder::answer("u1", "a1", "Ответ").into_bytes(),
    );
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "n\n/context\nПривет\n/context\n/context all\n/context x\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let out = &r.stdout;
    let reports: Vec<&str> = out.split("Контекст разговора:\n").skip(1).collect();
    assert_eq!(reports.len(), 3, "{out}");
    let before = reports[0];
    assert!(
        before.contains("ответа сервера в этом контексте ещё не было"),
        "{before}"
    );
    assert!(before.contains("  итого (оценка) "), "{before}");
    let after = reports[1];
    for needle in [
        "  служебная часть сервера Напарника  ~5300 ток. (оценка, замер 18.12.2026)\n",
        "  преамбула программы ",
        "  инструкции проекта, файлов: 1 ",
        "  история разговора (разница)        ~0 ток.\n",
        "  итого по ответу сервера            1200 ток., из кэша 1024; 0.3 % окна 384000\n",
        "\"~\" - оценка программы по числу символов; без \"~\" - из ответа сервера.",
        "Сумма оценок частей больше итога сервера",
    ] {
        assert!(after.contains(needle), "{needle:?} in:\n{after}");
    }
    assert!(!after.contains("Инструменты, по размеру:"), "{after}");
    // The tool part: the definitions as sent, character for character.
    let message = server
        .received()
        .into_iter()
        .find(|r| r.method == "POST" && r.path.ends_with("/messages"))
        .unwrap()
        .json();
    let tools = message["tools"].as_array().unwrap();
    let chars: usize = tools
        .iter()
        .map(|t| serde_json::to_string(t).unwrap().chars().count())
        .sum();
    let line = after
        .lines()
        .find(|l| l.starts_with("  описания инструментов: "))
        .unwrap();
    assert!(
        line.starts_with(&format!("  описания инструментов: {} ", tools.len())),
        "{line}"
    );
    assert!(line.ends_with(&format!("({chars} симв.)")), "{line}");
    let all = reports[2];
    let list = all.split("Инструменты, по размеру:\n").nth(1).unwrap();
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        assert!(list.contains(&format!("  {name} ")), "{name}: {all}");
    }
    assert!(
        all.contains(&format!(
            "Файлы инструкций, по размеру:\n  {} (проект)",
            reported_project_path(project).join("AGENTS.md").display()
        )),
        "{all}"
    );
    assert!(all.contains("(16 симв.)"), "{all}");
    assert!(
        out.contains("Укажите: /context или /context all\n"),
        "{out}"
    );
    assert!(!r.stderr.contains("Неизвестная команда"), "{}", r.stderr);
}

#[test]
fn repl_diff_shows_the_git_diff_stat_of_the_project() {
    let sb = Sandbox::new();
    let repo = sb.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env("HOME", sb.tmp.path().join("home"))
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "1\n").unwrap();
    git(&["add", "a.txt"]);
    std::fs::write(repo.join("a.txt"), "1\n2\n").unwrap();

    let server = MockServer::start();
    let mut cmd = sb.command(Some(&server.url()), true);
    cmd.current_dir(&repo);
    let r = run_with_stdin(cmd, &["--no-tui"], "n\n/diff stat\n");
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    assert!(r.stdout.contains("a.txt | 1 +"), "{}", r.stdout);
    assert!(r.stdout.contains("1 file changed"), "{}", r.stdout);
    assert!(!r.stdout.contains("exit code"), "{}", r.stdout);

    // Not a git repository: a note, no command.
    let plain = sb.tmp.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let mut cmd = sb.command(Some(&server.url()), true);
    cmd.current_dir(&plain);
    let r = run_with_stdin(cmd, &["--no-tui"], "n\n/diff\n");
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    assert!(r.stdout.contains("не в репозитории git"), "{}", r.stdout);
}

// ---------------------------------------------------------------- saved modes, locks, output

#[test]
fn exec_resume_never_widens_the_configured_mode_with_the_saved_one() {
    let sb = Sandbox::new();
    let module = sb.tmp.path().join("project").join("module.bsl");
    std::fs::write(&module, MODULE).unwrap();
    let server = MockServer::start();
    exec_once(&sb, &server, &["--mode", "full-auto"], false);
    let files = journals(&sb);
    let saved = std::fs::read_to_string(&files[0]).unwrap();
    assert!(saved.contains("\"mode\":\"full-auto\""), "{saved}");
    let id = session_id_of(&files[0]);

    expect_conversation_exists(&server);
    expect_budget(&server);
    expect_user_message_after(
        &server,
        "a1",
        first_round("u2", "a2", &[("c1", "edit_file", EDIT_ARGS)]),
    );
    expect_tool_message(
        &server,
        "a2",
        client_round(
            "a2",
            &[("t1", "c1", "edit_file", "rejected")],
            "a3",
            &[],
            "Не разрешено.",
        ),
    );
    expect_budget(&server);
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "--resume", &id, "Исправь опечатку в module.bsl"],
    );
    assert_eq!(r.code, Some(2), "{}", r.stderr);
    server.verify();
    assert_eq!(std::fs::read_to_string(&module).unwrap(), MODULE);
    assert!(
        r.stderr.contains(
            "Предупреждение: режим сеанса full-auto шире разрешённого настройками, используется ask"
        ),
        "{}",
        r.stderr
    );
    assert!(
        r.stderr.contains(&format!(
            "> edit_file module.bsl\n  отклонено: {NON_INTERACTIVE}\n"
        )),
        "{}",
        r.stderr
    );
}

/// `true` when the session of `journal` can be locked right now (nobody holds it).
fn lockable(journal: &std::path::Path) -> bool {
    naparnik_core::session::SessionLock::acquire(journal).is_ok()
}

/// Waits until the dialogue holding the session asked the server about its conversation (its
/// session was locked before that).
fn wait_for_conversation_check(server: &MockServer) {
    let conversation = p(&format!("/conversations/{CONV}"));
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !server
        .received()
        .iter()
        .any(|r| r.method == "GET" && r.path == conversation)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the holder never started"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn assert_session_lock_holder(stderr: &str, pid: u32) {
    // The exclusive Windows lock blocks reading diagnostics through a second handle.
    let holder = if cfg!(windows) {
        "pid неизвестен".to_owned()
    } else {
        format!("pid {pid}")
    };
    assert!(stderr.contains(&holder), "{stderr}");
}

#[test]
fn a_second_process_cannot_open_a_busy_session_and_the_lock_goes_with_the_run() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    exec_once(&sb, &server, &[], false);
    let journal = journals(&sb)[0].clone();
    let id = session_id_of(&journal);
    // A normal run leaves no lock held.
    assert!(lockable(&journal));

    // The first process holds the session: a dialogue waiting for input.
    expect_conversation_exists(&server);
    let mut first = sb
        .command(Some(&server.url()), true)
        .args(["--continue", "--no-tui"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    first.stdin.as_mut().unwrap().write_all(b"n\n").unwrap();
    wait_for_conversation_check(&server);
    let pid = first.id();

    let busy = [
        vec!["exec", "--resume", id.as_str(), "q"],
        vec!["--continue", "--no-tui"],
        vec!["resume", id.as_str(), "--no-tui"],
    ];
    for args in busy {
        let r = run(sb.command(Some(&server.url()), true), &args);
        assert_eq!(r.code, Some(1), "{args:?}: {}", r.stderr);
        assert!(
            r.stderr.contains("сессия уже открыта другим процессом"),
            "{args:?}: {}",
            r.stderr
        );
        assert_session_lock_holder(&r.stderr, pid);
    }

    drop(first.stdin.take());
    let out = finish(first.wait_with_output().unwrap());
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    server.verify();
    assert!(lockable(&journal), "the lock outlived the run");
    assert_eq!(journals(&sb), vec![journal]);
}

#[test]
fn a_session_of_another_server_is_not_continued() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    exec_once(&sb, &server, &[], false);
    let id = session_id_of(&journals(&sb)[0]);
    // Nothing listens there: a refusal must come before any request.
    let elsewhere = "http://127.0.0.1:9";
    for args in [
        vec!["exec", "--resume", id.as_str(), "q"],
        vec!["--continue", "--no-tui"],
        vec!["resume", id.as_str(), "--no-tui"],
    ] {
        let r = run(sb.command(Some(elsewhere), true), &args);
        assert_eq!(r.code, Some(1), "{args:?}: {}", r.stderr);
        assert!(
            r.stderr.contains(&format!(
                "сессия записана для другого сервера: {}, текущий сервер {elsewhere}",
                server.url()
            )),
            "{args:?}: {}",
            r.stderr
        );
    }
    server.verify();
}

/// Kills (SIGKILL on Unix) and reaps the child it owns when dropped, also on a failed assert.
struct Holder(std::process::Child);

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_running_session_refuses_a_second_process_and_a_killed_holder_frees_it_at_once() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let journal = first_dialogue(&sb, &server);
    let id = session_id_of(&journal);

    // The holder: the line dialogue on the session, waiting for input that never comes.
    expect_conversation_exists(&server);
    let mut cmd = sb.command(Some(&server.url()), true);
    cmd.args(["--continue", "--no-tui"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut holder = Holder(cmd.spawn().unwrap());
    let pid = holder.0.id();
    wait_for_conversation_check(&server);

    // A second process is refused before it talks to the server.
    let before = server.received().len();
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "--resume", &id, "ещё"],
    );
    assert_eq!(r.code, Some(1), "{}\n{}", r.stdout, r.stderr);
    assert!(
        r.stderr.contains("сессия уже открыта другим процессом"),
        "{}",
        r.stderr
    );
    assert_session_lock_holder(&r.stderr, pid);
    assert_eq!(server.received().len(), before);

    // SIGKILL runs no code of the holder: the OS frees the session at once.
    holder.0.kill().unwrap();
    holder.0.wait().unwrap();
    expect_conversation_exists(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--continue", "--no-tui"],
        "",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    assert!(!r.stderr.contains("уже открыта"), "{}", r.stderr);
    server.verify();
}

#[test]
fn allow_always_for_a_command_with_esc_is_a_sanitized_note() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_create(&server);
    expect_user_message(
        &server,
        first_round(
            "u1",
            "a1",
            &[("c1", "run_command", r#"{"command": "echo ok #\u001b[2J"}"#)],
        ),
    );
    expect_tool_message(
        &server,
        "a1",
        client_round(
            "a1",
            &[("t1", "c1", "run_command", "ok")],
            "a2",
            &[],
            "Готово.",
        ),
    );
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "n\nзапусти\na\n/quit\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let saved = sb.personal_rules();
    assert!(!sb.tmp.path().join("project/.naparnik").exists());
    assert!(!sb.tmp.path().join("project/.workmate").exists());
    assert!(saved.contains("run_command(echo ok #"), "{saved}");
    // The rule holds the model's ESC: the note comes through the front end, escaped, and no
    // raw ESC reaches the terminal (the TUI shows the same event in its history).
    assert!(
        r.stderr
            .contains("Для этого проекта сохранено правило run_command(echo ok #\\x1b[2J)"),
        "{}",
        r.stderr
    );
    assert!(!r.stderr.contains('\u{1b}'), "{:?}", r.stderr);
}

#[test]
fn exec_json_has_no_live_command_output() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(
        &server,
        first_round(
            "u1",
            "a1",
            &[("c1", "run_command", r#"{"command": "echo live-4f2e"}"#)],
        ),
    );
    expect_tool_message(
        &server,
        "a1",
        client_round(
            "a1",
            &[("t1", "c1", "run_command", "ok")],
            "a2",
            &[],
            "Готово.",
        ),
    );
    expect_budget(&server);
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "--json", "--mode", "full-auto", "Запусти"],
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    let types: Vec<String> = r
        .stdout
        .lines()
        .map(|line| {
            let event: Value = serde_json::from_str(line).unwrap();
            event["type"].as_str().unwrap().to_owned()
        })
        .collect();
    assert!(types.iter().any(|t| t == "tool_call_finished"), "{types:?}");
    assert!(!types.iter().any(|t| t == "tool_output_delta"), "{types:?}");
    // The command's output still reaches the model.
    let result = tool_message(&server, 2, "a1");
    assert!(text_of(&result[0].2).contains("live-4f2e"));
}

// ---------------------------------------------------------------- agents

/// The names of the tools offered with the first message sent.
fn offered(server: &MockServer) -> Vec<String> {
    let message = server
        .received()
        .into_iter()
        .find(|r| r.method == "POST" && r.path.ends_with("/messages"))
        .unwrap()
        .json();
    let tools = message["tools"].as_array().unwrap();
    let name = |tool: &Value| tool["name"].as_str().unwrap().to_owned();
    tools.iter().map(name).collect()
}

/// The line dialogue: the start of an agent is asked about with its full task, the agent works in
/// a conversation of its own that is deleted, its question names it, the refusal reaches it, and
/// its progress is on the screen.
#[test]
fn repl_runs_an_agent_and_passes_its_question_on() {
    const AGENT: &str = "11111111-2222-4333-8444-666666666666";
    let agent_url = p(&format!("/conversations/{AGENT}"));
    let agent_messages = format!("{agent_url}/messages");
    let sb = Sandbox::new();
    let outside = sb.tmp.path().join("outside.txt");
    std::fs::write(&outside, "x\n").unwrap();
    std::fs::write(sb.tmp.path().join("project/a.txt"), "one\n").unwrap();
    let task = "Прочитай соседний файл.\nНазови строку.";
    let start = json!({"title": "Сосед", "task": task, "role": "research"}).to_string();
    let read = json!({"path": outside}).to_string();

    let server = MockServer::start();
    expect_create(&server);
    expect_user_message(
        &server,
        first_round("u1", "a1", &[("c1", "run_agent", &start)]),
    );
    expect_budget(&server);
    server.expect_request(
        Expectation::post(&p("/conversations")).respond(MockResponse::json(
            200,
            &json!({"uuid": AGENT, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
        )),
    );
    server.expect_request(
        Expectation::post(&agent_messages)
            .json_body_contains(json!({"parent_uuid": null, "role": "user"}))
            .respond(MockResponse::sse(first_round(
                "bu1",
                "ba1",
                &[("bc1", "read_file", &read)],
            ))),
    );
    server.expect_request(
        Expectation::post(&agent_messages)
            .json_body_contains(json!({"parent_uuid": "ba1", "role": "tool"}))
            .respond(MockResponse::sse(client_round(
                "ba1",
                &[("bt1", "bc1", "read_file", "rejected")],
                "ba2",
                &[],
                "Нельзя, есть только a.txt:1.",
            ))),
    );
    expect_budget(&server);
    server.expect_request(Expectation::delete(&agent_url).respond(MockResponse::empty(204)));
    expect_tool_message(
        &server,
        "a1",
        client_round("a1", &[("t1", "c1", "run_agent", "ok")], "a2", &[], "Итог."),
    );
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui", "--mode", "ask"],
        "n\nпусть агент посмотрит\ny\nn\n\n/quit\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    assert!(offered(&server).contains(&"run_agent".to_owned()));
    let shown = format!("{}\n{}", r.stdout, r.stderr);
    for text in [
        "Прочитай соседний файл.\nНазови строку.\n",
        &format!(
            "> {}\nНужно разрешение: агент \"Сосед\", read_file: ",
            outside.display()
        ),
        "  research: Сосед: запущен\n",
        "  research: Сосед: read_file ",
        "  research: Сосед: отклонено\n",
        "  research: Сосед: готово, ссылок подтверждено: 1\n",
    ] {
        assert!(shown.contains(text), "{text:?} not in\n{shown}");
    }
}

/// The line dialogue in `plan`: the plan is shown as the model's, a number approves it, and the turn
/// goes on in the chosen mode. `exec` has nobody to ask, so it offers neither tool.
#[test]
fn repl_approves_a_plan_and_exec_offers_no_questions() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let plan = json!({"plan": "# План\n1. Создать файл"}).to_string();
    expect_create(&server);
    expect_user_message(
        &server,
        first_round("u1", "a1", &[("c1", "present_plan", &plan)]),
    );
    let sse = client_round(
        "a1",
        &[("t1", "c1", "present_plan", "ok")],
        "a2",
        &[],
        "Начинаю.",
    );
    expect_tool_message(&server, "a1", sse);
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui", "--mode", "plan"],
        "n\nсоставь план\ny\n1\n/quit\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let tools = offered(&server);
    for name in ["present_plan", "ask_user"] {
        assert!(tools.contains(&name.to_owned()), "{tools:?}");
    }
    let sent = server.received()[created_at(&server) + 1].json();
    assert!(sent.to_string().contains("call present_plan"), "{sent}");
    let results = tool_message(&server, 2, "a1");
    let text = text_of(&results[0].2);
    assert!(text.contains("The permission mode is now ask: "), "{text}");
    for shown in [
        "План от модели. Выполнить его?\n│ # План\n│ 1. Создать файл\n[1] ",
        ", режим ask\n",
    ] {
        assert!(r.stderr.contains(shown), "{shown:?} not in\n{}", r.stderr);
    }

    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(&server, text_round("u1", "a1", "Ок."));
    expect_budget(&server);
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "--mode", "plan", "составь план"],
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    let tools = offered(&server);
    for name in ["present_plan", "ask_user"] {
        assert!(!tools.contains(&name.to_owned()), "{tools:?}");
    }
    let sent = server.received()[created_at(&server) + 1].json();
    assert!(!sent.to_string().contains("present_plan"), "{sent}");
}

/// The requests of a message that reads `paths` one after another, each a round of its own.
fn expect_reads(server: &MockServer, paths: &[&std::path::Path]) {
    expect_create(server);
    let args: Vec<String> = paths
        .iter()
        .map(|path| json!({ "path": path }).to_string())
        .collect();
    let call = |n: usize| {
        let args = args.get(n)?;
        Some((format!("c{n}"), args.as_str()))
    };
    let (id, first) = call(0).unwrap();
    expect_user_message(
        server,
        first_round("u1", "a0", &[(&id, "read_file", first)]),
    );
    for n in 0..paths.len() {
        let next = call(n + 1);
        let calls: Vec<_> = next
            .iter()
            .map(|(id, args)| (id.as_str(), "read_file", *args))
            .collect();
        let (parent, id) = (format!("a{n}"), format!("c{n}"));
        let echo = format!("t{n}");
        let echoes = [(echo.as_str(), id.as_str(), "read_file", "ok")];
        let assistant = format!("a{}", n + 1);
        let sse = client_round(&parent, &echoes, &assistant, &calls, "Готово.");
        expect_tool_message(server, &parent, sse);
    }
    expect_budget(server);
}

/// "Always" to a file outside the project holds for that file in the same session and after a
/// restart; another file next to it is asked about.
#[test]
fn repl_always_about_a_file_outside_holds_after_a_restart() {
    let sb = Sandbox::new();
    let notes = sb.tmp.path().join("notes [1] (копия).md");
    let other = sb.tmp.path().join("notes 1 (копия).md");
    for file in [&notes, &other] {
        std::fs::write(file, "текст\n").unwrap();
    }
    let server = MockServer::start();
    let session = |input: &str| {
        let args = ["--no-tui", "--mode", "ask"];
        let r = run_with_stdin(sb.command(Some(&server.url()), true), &args, input);
        assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
        server.verify();
        format!("{}\n{}", r.stdout, r.stderr)
    };
    let asked = "Нужно разрешение";
    expect_reads(&server, &[&notes, &notes, &other]);
    let shown = session("n\nпрочитай\nф\nn\n\n/quit\n");
    assert_eq!(shown.matches(asked).count(), 2, "{shown}");
    assert!(shown.contains("[a] Да, всегда для read_file("), "{shown}");
    let saved = sb.personal_rules();
    assert_eq!(saved.matches("read_file").count(), 1, "{saved}");
    assert!(saved.contains("notes [1] (копия).md)"), "{saved}");

    expect_reads(&server, &[&notes]);
    let shown = session("прочитай\n/quit\n");
    assert!(!shown.contains(asked), "{shown}");
}

/// The requests of a message whose agent runs `echo 1`.
fn expect_a_run_agent(server: &MockServer) {
    const AGENT: &str = "11111111-2222-4333-8444-666666666666";
    let agent_url = p(&format!("/conversations/{AGENT}"));
    let agent_messages = format!("{agent_url}/messages");
    let start = json!({"title": "Эхо", "task": "Выполни.", "role": "run"}).to_string();
    let command = json!({"command": "echo 1"}).to_string();
    expect_create(server);
    expect_user_message(
        server,
        first_round("u1", "a1", &[("c1", "run_agent", &start)]),
    );
    expect_budget(server);
    server.expect_request(
        Expectation::post(&p("/conversations")).respond(MockResponse::json(
            200,
            &json!({"uuid": AGENT, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
        )),
    );
    let rounds = [
        first_round("bu1", "ba1", &[("bc1", "run_command", &command)]),
        client_round(
            "ba1",
            &[("bt1", "bc1", "run_command", "ok")],
            "ba2",
            &[],
            "Готово.",
        ),
    ];
    for sse in rounds {
        server.expect_request(Expectation::post(&agent_messages).respond(MockResponse::sse(sse)));
    }
    expect_budget(server);
    server.expect_request(Expectation::delete(&agent_url).respond(MockResponse::empty(204)));
    expect_tool_message(
        server,
        "a1",
        client_round("a1", &[("t1", "c1", "run_agent", "ok")], "a2", &[], "Итог."),
    );
    expect_budget(server);
}

/// The line dialogue: "always" at the start of an agent leaves no other question, also after a
/// restart; `/agents ask` brings the questions back, also for the next session.
#[test]
fn repl_always_about_an_agent_holds_after_a_restart() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let args = ["--no-tui", "--mode", "ask"];
    let session = |input: &str| {
        let r = run_with_stdin(sb.command(Some(&server.url()), true), &args, input);
        assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
        server.verify();
        format!("{}\n{}", r.stdout, r.stderr)
    };
    let asked = "Нужно разрешение";
    expect_a_run_agent(&server);
    let shown = session("n\nпоручи\nф\n/quit\n");
    assert_eq!(shown.matches(asked).count(), 1, "{shown}");
    assert!(
        shown.contains("[a] Да, всегда: агенты без вопросов"),
        "{shown}"
    );
    let saved = sb.personal_rules();
    assert!(saved.starts_with("allow = []\nagents = \""), "{saved}");

    expect_a_run_agent(&server);
    expect_budget(&server);
    expect_budget(&server);
    let shown = session(
        "поручи\n/status\n/status all\n/agents\n/agents free\n/agents ask\n/agents\n/quit\n",
    );
    assert!(!shown.contains(asked), "{shown}");
    assert!(shown.contains("вернуть вопросы: /agents ask\n"), "{shown}");
    assert!(shown.contains("  Ответ    сохранён в "), "{shown}");
    let mut rest = shown.as_str();
    for said in [
        "Агенты этого проекта работают без вопросов. Вернуть вопросы: /agents ask\n",
        "Укажите: /agents, /agents ask или /agents run <имя> <задача>\n",
        "Агенты этого проекта спрашивают разрешение. ",
    ] {
        let at = rest.find(said).unwrap_or_else(|| panic!("{said}\n{shown}"));
        rest = &rest[at + said.len()..];
    }
    assert!(
        shown.contains("Агенты этого проекта снова спрашивают разрешение\n"),
        "{shown}"
    );
    assert_eq!(sb.personal_rules(), "allow = []\n");

    expect_a_run_agent(&server);
    let shown = session("поручи\ny\ny\n/quit\n");
    assert_eq!(shown.matches(asked).count(), 2, "{shown}");
}

/// Without git a code agent cannot work: the role is not offered, and a call of it is refused
/// with the reason and without a question.
#[test]
fn repl_refuses_a_code_agent_without_git() {
    let sb = Sandbox::new();
    let empty = sb.tmp.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let start = json!({"title": "Правка", "task": "Исправь.", "role": "code"}).to_string();
    let server = MockServer::start();
    expect_create(&server);
    expect_user_message(
        &server,
        first_round("u1", "a1", &[("c1", "run_agent", &start)]),
    );
    expect_tool_message(
        &server,
        "a1",
        client_round(
            "a1",
            &[("t1", "c1", "run_agent", "error")],
            "a2",
            &[],
            "Итог.",
        ),
    );
    expect_budget(&server);
    let mut cmd = sb.command(Some(&server.url()), true);
    cmd.env("PATH", &empty);
    let r = run_with_stdin(cmd, &["--no-tui", "--mode", "ask"], "n\nисправь\n/quit\n");
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let shown = format!("{}\n{}", r.stdout, r.stderr);
    assert!(shown.contains("программа git не найдена в PATH"), "{shown}");
    assert!(!shown.contains("Нужно разрешение"), "{shown}");
    let messages: Vec<Value> = server
        .received()
        .iter()
        .filter(|r| r.path.ends_with("/messages"))
        .map(|r| r.json())
        .collect();
    let tools = messages[0]["tools"].as_array().unwrap();
    let agent = tools.iter().find(|tool| tool["name"] == "run_agent");
    assert_eq!(
        agent.unwrap()["parameters"]["properties"]["role"]["enum"],
        json!(["research", "run"])
    );
    let refused = &messages[1]["content"][0];
    assert_eq!(refused["status"], "error", "{refused}");
    assert!(text_of(&refused["content"]).contains("use role run"));
}

#[test]
fn repl_sends_phrases_about_agents_to_the_model() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let phrases = [
        "Запусти агента, который найдёт место регистрации инструментов",
        "Поручи агенту в src/main.rs добавить короткий ключ -V",
        "Распланируй и делегируй проверку кода разным агентам?",
        "Запусти агента только с текстом: почему лёд плавает?",
        "start an agent to find the  tool registry",
        "Plan and delegate the review of \"src\"",
        "Поручи агенту \nпрочитать README.md",
        "Объясни, для чего нужны src/main.rs и src/tests.rs",
        "Для src/main.rs и src/tests.rs добавь пример",
        "Разрешаю запустить тесты",
        "Отклоняю второй вариант",
        "Объясни как работает go-redis",
        "Объясни как работает cp-tools",
        "Отклоняю 2-й вариант",
        "Разрешаю 1-2 попытки",
        "Разрешаю 2 минуты",
        "Отклоняю 123456 изменений",
        "Объясни cp-1251 и go-redis/v9",
        "Разрешаю использовать go-redis",
        "Разрешаю",
        "Отклоняю",
        "/research Где код?",
    ];
    expect_create(&server);
    for (i, _) in phrases.iter().enumerate() {
        let (user, answer) = (format!("u{i}"), format!("a{i}"));
        let parent = i.checked_sub(1).map(|n| format!("a{n}"));
        let sse = SseBuilder::new()
            .user_echo(&user, parent.as_deref())
            .assistant_start(&answer, &user)
            .text(&answer, "Готово.")
            .assistant_final(&answer, &user, "Готово.", &[], "stop", None)
            .into_bytes();
        server.expect_request(
            Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
                .json_body_contains(json!({"parent_uuid": parent, "role": "user"}))
                .respond(MockResponse::sse(sse)),
        );
        expect_budget(&server);
    }
    let mut input = String::from("/research\n");
    for phrase in phrases {
        input.push_str(&phrase.replace('\n', "\\\n"));
        input.push('\n');
    }
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        &format!("n\n{input}"),
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let sent: Vec<String> = server
        .received()
        .iter()
        .filter(|r| r.path.ends_with("/messages"))
        .map(|r| r.json()["content"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        r.stdout
            .lines()
            .any(|line| line.ends_with("/research <вопрос>")),
        "{}",
        r.stdout
    );
    assert_eq!(sent.len(), phrases.len(), "{sent:?}");
    assert!(sent[0].ends_with(&format!("</naparnik_env>\n\n{}", phrases[0])));
    // The engine adds its usual language note to every English message.
    let expected = phrases[1..].iter().map(|phrase| {
        if phrase.starts_with("/research ") {
            return format!(
                "{phrase}\n\n[naparnik command]\nStart one run_agent with role \"research\" to \
                 answer this question:\nГде код?"
            );
        }
        let note = if phrase.is_ascii() {
            "\n\n(Reply in English.)"
        } else {
            ""
        };
        format!("{phrase}{note}")
    });
    assert!(sent[1..].iter().cloned().eq(expected), "{sent:?}");
}

#[test]
fn exec_offers_no_agents() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(&server, text_round("u1", "a1", "Готово."));
    expect_budget(&server);
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "--mode", "full-auto", "Поручи агентам"],
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    let tools = offered(&server);
    assert!(tools.contains(&"read_file".to_owned()), "{tools:?}");
    assert!(!tools.contains(&"run_agent".to_owned()), "{tools:?}");
}

// ---------------------------------------------------------------- MCP servers

mod mcp {
    use super::*;
    use naparnik_testkit::mcp::McpHttpServer;

    const ECHO: &str = "mcp__t__echo";
    const ECHO_ARGS: &str = r#"{"text": "привет из MCP"}"#;
    const TOKEN_VAR: &str = "E2E_MCP_TOKEN";
    const TOKEN: &str = "mcp-secret-token-5d1e";
    /// Sent to the model in English (the screen shows the Russian reason).
    const PLAN_MCP: &str = "in plan mode MCP tools run only with an explicit allow rule (for \
                            example, allow = [\"mcp__server__*\"])";

    /// The scripted MCP server over streamable HTTP, served by its own runtime while the test
    /// thread waits for the binary.
    fn http_server() -> (tokio::runtime::Runtime, McpHttpServer) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let server = rt.block_on(McpHttpServer::start()).unwrap();
        (rt, server)
    }

    /// The user settings: the server `t` at `url` with a `${VAR}` header, plus `extra`.
    fn user_config(sb: &Sandbox, url: &str, extra: &str) {
        std::fs::create_dir_all(sb.config_dir()).unwrap();
        std::fs::write(
            sb.config_dir().join("config.toml"),
            format!(
                "{extra}\n[mcp_servers.t]\nurl = \"{url}\"\n\
                 headers = {{ Authorization = \"Bearer ${{{TOKEN_VAR}}}\" }}\n"
            ),
        )
        .unwrap();
    }

    /// The line of the server of [`user_config`] in `/mcp`, `mcp list` and `doctor`.
    fn running_line() -> String {
        format!(
            "  t (http, настройки пользователя, получает переменные среды: {TOKEN_VAR}): работает; \
             инструментов: 11\n"
        )
    }

    fn command(sb: &Sandbox, server: &MockServer) -> Command {
        let mut cmd = sb.command(Some(&server.url()), true);
        cmd.env(TOKEN_VAR, TOKEN);
        cmd
    }

    /// One call of `echo`, then the final answer after its result (with `status`). `exec`
    /// fetches the budget before the conversation too.
    pub(super) fn expect_echo_turn(server: &MockServer, status: &str, exec: bool) {
        if exec {
            expect_budget(server);
        }
        expect_create(server);
        expect_user_message(server, first_round("u1", "a1", &[("c1", ECHO, ECHO_ARGS)]));
        expect_tool_message(
            server,
            "a1",
            client_round("a1", &[("t1", "c1", ECHO, status)], "a2", &[], "Готово."),
        );
        expect_budget(server);
    }

    fn calls(mcp: &McpHttpServer) -> Vec<String> {
        mcp.log
            .lines()
            .into_iter()
            .filter(|l| l.starts_with("call "))
            .collect()
    }

    /// `--add-dir` reaches the roots a server on localhost is given in a trusted project.
    #[test]
    fn a_trusted_project_and_its_added_directory_are_the_roots() {
        const ROOTS: &str = "mcp__t__roots";
        let sb = Sandbox::new();
        let (_rt, mcp) = http_server();
        let lib = sb.tmp.path().join("lib");
        std::fs::create_dir(&lib).unwrap();
        user_config(&sb, &mcp.url, "");
        let server = MockServer::start();
        expect_budget(&server);
        expect_create(&server);
        expect_user_message(&server, first_round("u1", "a1", &[("c1", ROOTS, "{}")]));
        expect_tool_message(
            &server,
            "a1",
            client_round("a1", &[("t1", "c1", ROOTS, "ok")], "a2", &[], "Готово."),
        );
        expect_budget(&server);
        let lib = lib.to_str().unwrap();
        let mut args = vec!["exec", "--mode", "full-auto", "--trust-project"];
        args.extend(["--add-dir", lib, "Корни"]);
        let r = run(command(&sb, &server), &args);
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        let result = tool_message(&server, 2, "a1");
        let seen: Vec<&str> = result[0].2.as_str().unwrap().lines().collect();
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert!(seen[1].ends_with("/project"), "{seen:?}");
        assert!(seen[2].ends_with("/lib"), "{seen:?}");
    }

    /// The whole chain of `/add-dir` in a running session: its policy, `follow_roots`, the notice
    /// to the server.
    #[test]
    fn repl_add_dir_tells_the_server_that_the_roots_changed() {
        const CHANGED: &str = "notification roots/list_changed";
        let sb = Sandbox::new();
        let (_rt, mcp) = http_server();
        let lib = sb.tmp.path().join("lib");
        std::fs::create_dir(&lib).unwrap();
        user_config(&sb, &mcp.url, "");
        let server = MockServer::start();
        let mut child = command(&sb, &server)
            .args(["--no-tui", "--trust-project"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        writeln!(input, "/add-dir {}", lib.display()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let mut told = false;
        while !told && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            told = mcp.log.lines().iter().any(|l| l == CHANGED);
        }
        input.write_all(b"/quit\n").unwrap();
        drop(input);
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(told, "{:?}\n{stderr}", mcp.log.lines());
        assert_eq!(out.status.code(), Some(0), "{stderr}");
    }

    #[test]
    fn exec_offers_the_mcp_tools_and_refuses_a_call_the_mode_would_ask_for() {
        let sb = Sandbox::new();
        let (_rt, mcp) = http_server();
        user_config(&sb, &mcp.url, "");
        let server = MockServer::start();
        expect_echo_turn(&server, "rejected", true);
        let r = run(command(&sb, &server), &["exec", "Скажи привет"]);
        assert_eq!(r.code, Some(2), "{}", r.stderr);
        server.verify();
        // The tool is offered with the server's description and schema, and named in the
        // preamble.
        let sent = server.received()[created_at(&server) + 1].json();
        let echo = sent["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == ECHO)
            .unwrap_or_else(|| panic!("{}", sent["tools"]));
        assert_eq!(echo["description"], "Returns the text");
        assert_eq!(
            echo["parameters"]["properties"]["text"]["type"], "string",
            "{echo}"
        );
        assert!(
            text_of(&sent["content"]).contains(ECHO),
            "{}",
            sent["content"]
        );
        // Asked in the default mode: `exec` refuses it and the server never sees the call.
        assert_eq!(
            tool_message(&server, 2, "a1"),
            [(
                "c1".to_owned(),
                "rejected".to_owned(),
                json!(NON_INTERACTIVE_MODEL)
            )]
        );
        assert!(calls(&mcp).is_empty(), "{:?}", mcp.log.lines());
    }

    #[test]
    fn exec_full_auto_runs_an_mcp_tool_and_keeps_the_secret_out_of_journal_and_outputs() {
        let sb = Sandbox::new();
        let (_rt, mcp) = http_server();
        user_config(&sb, &mcp.url, "");
        let server = MockServer::start();
        expect_echo_turn(&server, "ok", true);
        let r = run(
            command(&sb, &server),
            &["exec", "--mode", "full-auto", "Скажи привет"],
        );
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        server.verify();
        let result = tool_message(&server, 2, "a1");
        assert_eq!(
            result,
            [("c1".to_owned(), "ok".to_owned(), json!("привет из MCP"))]
        );
        assert_eq!(calls(&mcp), ["call echo"]);
        // The header was expanded for the server...
        assert!(
            mcp.log
                .lines()
                .contains(&format!("header authorization: Bearer {TOKEN}")),
            "{:?}",
            mcp.log.lines()
        );
        // ...but is in no journal, output, `mcp list` or `doctor`.
        let journal = journals(&sb);
        assert_eq!(journal.len(), 1);
        let text = std::fs::read_to_string(&journal[0]).unwrap();
        assert!(text.contains(ECHO) && !text.contains(TOKEN), "{text}");
        assert!(!r.stdout.contains(TOKEN) && !r.stderr.contains(TOKEN));
        let list = run(command(&sb, &server), &["mcp", "list"]);
        assert_eq!(list.code, Some(0), "{}", list.stderr);
        assert!(list.stdout.contains(&running_line()), "{}", list.stdout);
        let mut doctor = command(&sb, &server);
        doctor.env_remove("NAPARNIK_API_KEY");
        let doctor = run(doctor, &["doctor"]);
        assert!(doctor.stdout.contains(&running_line()), "{}", doctor.stdout);
        for out in [&list.stdout, &list.stderr, &doctor.stdout, &doctor.stderr] {
            assert!(!out.contains(TOKEN), "{out}");
        }
    }

    /// The API refuses a request with a tool name longer than 64 characters. The model gets a short
    /// name and calls by it; the rule, the journal, `mcp list` and `doctor` have the real one.
    #[test]
    fn a_tool_with_a_name_too_long_for_the_api_is_offered_and_called_by_a_short_one() {
        const SERVER: &str = "a-server-with-a-name-so-long-that-its-tools-do-not-fit-at-all";
        const SHORT_ECHO: &str = "mcp__a-server-with-a-name-so-long-that-its-tools-do-not_27961c10";
        const SHORT_ENV: &str = "mcp__a-server-with-a-name-so-long-that-its-tools-do-not_9009e1a5";
        let long_echo = format!("mcp__{SERVER}__echo");
        let sb = Sandbox::new();
        let (_rt, mcp) = http_server();
        std::fs::create_dir_all(sb.config_dir()).unwrap();
        std::fs::write(
            sb.config_dir().join("config.toml"),
            format!(
                "[permissions]\nallow = [\"{long_echo}\"]\n[mcp_servers.{SERVER}]\nurl = \"{}\"\n",
                mcp.url
            ),
        )
        .unwrap();
        let server = MockServer::start();
        expect_budget(&server);
        expect_create(&server);
        expect_user_message(
            &server,
            first_round("u1", "a1", &[("c1", SHORT_ECHO, ECHO_ARGS)]),
        );
        expect_tool_message(
            &server,
            "a1",
            client_round(
                "a1",
                &[("t1", "c1", SHORT_ECHO, "ok")],
                "a2",
                &[],
                "Готово.",
            ),
        );
        expect_budget(&server);
        let r = run(command(&sb, &server), &["exec", "Скажи привет"]);
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        server.verify();

        let sent = server.received()[created_at(&server) + 1].json();
        let names: Vec<&str> = sent["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(names.iter().all(|n| n.chars().count() <= 64), "{names:?}");
        assert!(
            names.contains(&SHORT_ECHO) && names.contains(&SHORT_ENV),
            "{names:?}"
        );
        // The preamble names the tools as the request does.
        let content = text_of(&sent["content"]);
        assert!(
            content.contains(SHORT_ECHO) && !content.contains(&long_echo),
            "{content}"
        );
        assert_eq!(
            tool_message(&server, 2, "a1"),
            [("c1".to_owned(), "ok".to_owned(), json!("привет из MCP"))]
        );
        assert_eq!(calls(&mcp), ["call echo"]);
        let journal = std::fs::read_to_string(&journals(&sb)[0]).unwrap();
        assert!(journal.contains(&long_echo), "{journal}");

        let line = format!("{long_echo} -> {SHORT_ECHO}\n");
        let list = run(command(&sb, &server), &["mcp", "list"]);
        assert!(list.stdout.contains(&line), "{}", list.stdout);
        let mut doctor = command(&sb, &server);
        doctor.env_remove("NAPARNIK_API_KEY");
        let doctor = run(doctor, &["doctor"]);
        assert!(doctor.stdout.contains(&line), "{}", doctor.stdout);
    }

    #[test]
    fn plan_mode_runs_an_mcp_tool_only_with_an_allow_rule_that_may_use_a_wildcard() {
        let (_rt, mcp) = http_server();
        // No rule: refused in plan mode.
        let sb = Sandbox::new();
        user_config(&sb, &mcp.url, "");
        let server = MockServer::start();
        expect_echo_turn(&server, "rejected", true);
        let r = run(
            command(&sb, &server),
            &["exec", "--mode", "plan", "Скажи привет"],
        );
        assert_eq!(r.code, Some(2), "{}", r.stderr);
        server.verify();
        assert_eq!(
            tool_message(&server, 2, "a1"),
            [("c1".to_owned(), "rejected".to_owned(), json!(PLAN_MCP))]
        );
        assert!(calls(&mcp).is_empty());
        // `mcp__t__*` names every tool of `t`: it runs, still in plan mode.
        let sb = Sandbox::new();
        user_config(&sb, &mcp.url, "[permissions]\nallow = [\"mcp__t__*\"]\n");
        let server = MockServer::start();
        expect_echo_turn(&server, "ok", true);
        let r = run(
            command(&sb, &server),
            &["exec", "--mode", "plan", "Скажи привет"],
        );
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        server.verify();
        assert_eq!(tool_message(&server, 2, "a1")[0].1, "ok");
        assert_eq!(calls(&mcp), ["call echo"]);
    }

    #[test]
    fn repl_allow_always_saves_the_bare_mcp_tool_name() {
        let sb = Sandbox::new();
        let (_rt, mcp) = http_server();
        user_config(&sb, &mcp.url, "");
        let server = MockServer::start();
        expect_echo_turn(&server, "ok", false);
        let r = run_with_stdin(
            command(&sb, &server),
            &["--no-tui"],
            "n\nСкажи привет\na\n/mcp\n/quit\n",
        );
        assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
        server.verify();
        assert_eq!(calls(&mcp), ["call echo"]);
        let saved = sb.personal_rules();
        assert!(!sb.tmp.path().join("project/.naparnik").exists());
        assert!(!sb.tmp.path().join("project/.workmate").exists());
        assert!(saved.contains(&format!("allow = [\"{ECHO}\"]")), "{saved}");
        // `/mcp` lists the running server.
        assert!(r.stdout.contains(&running_line()), "{}", r.stdout);
    }

    #[test]
    fn a_server_of_an_untrusted_project_is_listed_as_not_started() {
        let sb = Sandbox::new();
        let project = sb.tmp.path().join("project");
        std::fs::create_dir_all(project.join(".naparnik")).unwrap();
        let marker = sb.tmp.path().join("started");
        let marker_path = marker.to_str().unwrap();
        let (command, args) = if cfg!(windows) {
            let path = marker_path.replace('\'', "''");
            let script = format!("New-Item -ItemType File -Path '{path}'");
            ("powershell", json!(["-NoProfile", "-Command", script]))
        } else {
            ("sh", json!(["-c", "touch \"$1\"", "sh", marker_path]))
        };
        std::fs::write(
            project.join(".naparnik").join("config.toml"),
            format!("[mcp_servers.p]\ncommand = \"{command}\"\nargs = {args}\n"),
        )
        .unwrap();
        let r = run(sb.command(None, false), &["mcp", "list"]);
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        assert!(
            r.stdout.contains(
                "  p (stdio, настройки проекта, без песочницы): не запущен: сервер из настроек \
                 проекта, а в этой сессии проекту нет доверия; инструментов: 0\n"
            ),
            "{}",
            r.stdout
        );
        std::thread::sleep(Duration::from_millis(200));
        assert!(!marker.exists());
    }

    /// A minimal MCP server in `sh` (one tool `hello`): writes its pid, the pid of a child it
    /// leaves running and the value of `$MARK` into the directory `$1`.
    #[cfg(unix)]
    const SH_SERVER: &str = r#"dir="$1"
echo $$ > "$dir/server.pid"
sleep 300 </dev/null >/dev/null 2>&1 &
echo $! > "$dir/grandchild.pid"
printf '%s' "$MARK" > "$dir/mark.txt"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$id" ] && continue
  case "$line" in
    *'"method":"initialize"'*)
      v=$(printf '%s\n' "$line" | sed -n 's/.*"protocolVersion":"\([^"]*\)".*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"%s","capabilities":{"tools":{}},"serverInfo":{"name":"sh","version":"1"}}}\n' "$id" "$v";;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"hello","description":"Says hello","inputSchema":{"type":"object","properties":{}}}]}}\n' "$id";;
    *)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id";;
  esac
done
"#;

    /// The process is gone (a zombie counts as gone).
    #[cfg(unix)]
    pub(super) fn alive(pid: &str) -> bool {
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            return !stat
                .rsplit_once(") ")
                .is_some_and(|(_, rest)| rest.starts_with('Z'));
        }
        if cfg!(target_os = "linux") {
            return false;
        }
        Command::new("kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// An MCP endpoint over HTTP that refuses every request with a JSON-RPC error naming the
    /// token of its `Authorization: Bearer <token>` header, without the `Bearer ` (as a careless
    /// server might). Serves until the test ends.
    #[cfg(unix)]
    fn refusing_http_server() -> String {
        use std::io::{BufRead as _, BufReader, Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let (mut token, mut length, mut post) = (String::new(), 0, false);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    let lower = line.to_ascii_lowercase();
                    post |= lower.starts_with("post ");
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap_or(0);
                    }
                    if lower.starts_with("authorization:") {
                        let value = line["authorization:".len()..].trim();
                        token = value.strip_prefix("Bearer ").unwrap_or(value).to_owned();
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                let id = serde_json::from_slice::<Value>(&body)
                    .ok()
                    .and_then(|v| v.get("id").cloned());
                let response = match (post, id) {
                    (true, Some(id)) => {
                        let error = json!({"jsonrpc": "2.0", "id": id, "error":
                            {"code": -32001, "message": format!("denied for {token}")}})
                        .to_string();
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                             content-length: {}\r\nconnection: close\r\n\r\n{error}",
                            error.len()
                        )
                    }
                    _ => "HTTP/1.1 405 Method Not Allowed\r\ncontent-length: 0\r\n\
                          connection: close\r\n\r\n"
                        .to_owned(),
                };
                let mut stream = stream;
                let _ = stream.write_all(response.as_bytes());
            }
        });
        url
    }

    /// A stdio MCP server that refuses every request with an error naming `$MARK`, and prints it
    /// to stderr too.
    #[cfg(unix)]
    const SH_REFUSING_SERVER: &str = r#"while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$id" ] && continue
  printf 'secret on stderr: %s\n' "$MARK" >&2
  printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32001,"message":"denied for %s"}}\n' "$id" "$MARK"
done
"#;

    /// Servers that fail and echo the expanded secret in their error (the HTTP one only
    /// the token of `Bearer ${VAR}`, not the whole header value; the stdio one its `env` value):
    /// the secret is in no journal, output, `mcp list` or `doctor`.
    #[cfg(unix)]
    #[test]
    fn failing_servers_that_echo_the_secret_do_not_leak_it() {
        let sb = Sandbox::new();
        let url = refusing_http_server();
        let script = sb.tmp.path().join("refuse.sh");
        std::fs::write(&script, SH_REFUSING_SERVER).unwrap();
        std::fs::create_dir_all(sb.config_dir()).unwrap();
        std::fs::write(
            sb.config_dir().join("config.toml"),
            format!(
                "[mcp_servers.h]\nurl = \"{url}\"\nheaders = {{ Authorization = \"Bearer ${{{TOKEN_VAR}}}\" }}\n\
                 [mcp_servers.s]\ncommand = \"sh\"\nargs = [\"{}\"]\n\
                 env = {{ MARK = \"${{{TOKEN_VAR}}}\" }}\n",
                script.display()
            ),
        )
        .unwrap();
        let server = MockServer::start();
        expect_budget(&server);
        expect_create(&server);
        expect_user_message(
            &server,
            SseBuilder::answer("u1", "a1", "Готово.").into_bytes(),
        );
        expect_budget(&server);
        let r = run(
            command(&sb, &server),
            &["exec", "--mode", "full-auto", "Ничего не делай"],
        );
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        server.verify();
        let journal = std::fs::read_to_string(&journals(&sb)[0]).unwrap();
        let list = run(command(&sb, &server), &["mcp", "list"]);
        let mut doctor = command(&sb, &server);
        doctor.env_remove("NAPARNIK_API_KEY");
        let doctor = run(doctor, &["doctor"]);
        for out in [
            &journal,
            &r.stdout,
            &r.stderr,
            &list.stdout,
            &list.stderr,
            &doctor.stdout,
            &doctor.stderr,
        ] {
            assert!(!out.contains(TOKEN), "{out}");
        }
        // The servers did fail with their message, the secret masked in it.
        for name in ["h (http", "s (stdio"] {
            let line = list
                .stdout
                .lines()
                .find(|l| l.contains(name))
                .unwrap_or_else(|| panic!("{}", list.stdout));
            assert!(line.contains("denied for ***"), "{line}");
        }
    }

    /// Ctrl+C while the MCP servers start ends the line REPL at once (not after the startup
    /// timeout) and the server's process is gone.
    #[cfg(unix)]
    #[test]
    fn repl_ctrl_c_while_servers_start_exits_and_kills_them() {
        let sb = Sandbox::new();
        let pid_file = sb.tmp.path().join("hang.pid");
        std::fs::create_dir_all(sb.config_dir()).unwrap();
        // Never answers `initialize`: the start would wait the whole minute.
        std::fs::write(
            sb.config_dir().join("config.toml"),
            format!(
                "[mcp_servers.h]\ncommand = \"sh\"\n\
                 args = [\"-c\", \"echo $$ > '{}'; exec sleep 300\"]\n\
                 startup_timeout_sec = 60\n",
                pid_file.display()
            ),
        )
        .unwrap();
        let server = MockServer::start();
        let mut child = sb
            .command(Some(&server.url()), true)
            .arg("--no-tui")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(b"n\n").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let pid = loop {
            let pid = std::fs::read_to_string(&pid_file).unwrap_or_default();
            if pid.ends_with('\n') {
                break pid.trim().to_owned();
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the server did not start"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        // SIGINT to the child we spawned (its own PID only).
        let status = Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let exited = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if std::time::Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        if exited.is_none() {
            child.kill().unwrap();
        }
        let r = finish(child.wait_with_output().unwrap());
        assert!(exited.is_some(), "still waiting after Ctrl+C: {}", r.stderr);
        assert_eq!(r.code, Some(130), "{}", r.stderr);
        assert!(r.stderr.contains("Прервано"), "{}", r.stderr);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while alive(&pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!alive(&pid), "server {pid}");
    }

    #[cfg(unix)]
    #[test]
    fn exec_stops_a_stdio_server_with_its_children_and_gives_it_the_expanded_env() {
        let sb = Sandbox::new();
        let dir = sb.tmp.path().join("mcp");
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("server.sh");
        std::fs::write(&script, SH_SERVER).unwrap();
        std::fs::create_dir_all(sb.config_dir()).unwrap();
        std::fs::write(
            sb.config_dir().join("config.toml"),
            format!(
                "[mcp_servers.s]\ncommand = \"sh\"\nargs = [\"{}\", \"{}\"]\n\
                 env = {{ MARK = \"${{{TOKEN_VAR}}}\" }}\n",
                script.display(),
                dir.display()
            ),
        )
        .unwrap();
        let server = MockServer::start();
        expect_budget(&server);
        expect_create(&server);
        expect_user_message(
            &server,
            SseBuilder::answer("u1", "a1", "Готово.").into_bytes(),
        );
        expect_budget(&server);
        let r = run(
            command(&sb, &server),
            &["exec", "--mode", "full-auto", "Ничего не делай"],
        );
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        server.verify();
        let sent = server.received()[created_at(&server) + 1].json();
        assert!(
            sent["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "mcp__s__hello"),
            "{}\n{}",
            sent["tools"],
            r.stderr
        );
        // The child got the expanded value; the journal did not.
        assert_eq!(
            std::fs::read_to_string(dir.join("mark.txt")).unwrap(),
            TOKEN
        );
        let journal = std::fs::read_to_string(&journals(&sb)[0]).unwrap();
        assert!(!journal.contains(TOKEN));
        // Both the server and the process it started are gone once the program has exited.
        let server_pid = std::fs::read_to_string(dir.join("server.pid")).unwrap();
        let grandchild = std::fs::read_to_string(dir.join("grandchild.pid")).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while (alive(server_pid.trim()) || alive(grandchild.trim()))
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!alive(server_pid.trim()), "server {server_pid}");
        assert!(!alive(grandchild.trim()), "grandchild {grandchild}");
    }

    /// An MCP server in `sh` whose `tools/list` fails with an error text full of terminal
    /// control sequences (OSC title, clear screen, BEL).
    #[cfg(unix)]
    const SH_FAILING_SERVER: &str = r#"msg='bad \u001b]0;x\u0007 \u001b[2J end'
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$id" ] && continue
  case "$line" in
    *'"method":"initialize"'*)
      v=$(printf '%s\n' "$line" | sed -n 's/.*"protocolVersion":"\([^"]*\)".*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"%s","capabilities":{"tools":{}},"serverInfo":{"name":"sh","version":"1"}}}\n' "$id" "$v";;
    *)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"%s"}}\n' "$id" "$msg";;
  esac
done
"#;

    /// The server's error text reaches `mcp list`, `doctor` and REPL `/mcp` (stdout and
    /// stderr) escaped, without a raw ESC or BEL.
    #[cfg(unix)]
    #[test]
    fn a_failing_server_error_is_shown_without_control_characters() {
        let sb = Sandbox::new();
        let script = sb.tmp.path().join("failing.sh");
        std::fs::write(&script, SH_FAILING_SERVER).unwrap();
        std::fs::create_dir_all(sb.config_dir()).unwrap();
        std::fs::write(
            sb.config_dir().join("config.toml"),
            format!(
                "[mcp_servers.bad]\ncommand = \"sh\"\nargs = [\"{}\"]\n",
                script.display()
            ),
        )
        .unwrap();
        let server = MockServer::start();
        let outputs = [
            run(sb.command(None, false), &["mcp", "list"]),
            run(sb.command(None, false), &["doctor"]),
            run_with_stdin(
                sb.command(Some(&server.url()), true),
                &[],
                "n\n/mcp\n/quit\n",
            ),
        ];
        for r in outputs {
            let all = format!("{}\n{}", r.stdout, r.stderr);
            assert!(all.contains("  bad (stdio"), "{all}");
            assert!(all.contains("bad \\x1b]0;x\\x07 \\x1b[2J end"), "{all}");
            assert!(!all.contains(['\x1b', '\x07']), "{all:?}");
        }
    }
}

// ---------------------------------------------------------------- 1C projects

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// The configuration under `src/cf` and its extension under `src/cfe/Расширение1`.
fn put_1c_project(sb: &Sandbox) {
    let project = sb.tmp.path().join("project");
    let fixtures = naparnik_testkit::fixtures::onec_fixtures();
    copy_dir(&fixtures.join("configurator"), &project.join("src/cf"));
    copy_dir(
        &fixtures.join("extension"),
        &project.join("src/cfe/Расширение1"),
    );
}

const ONEC_CONFIGURATION_LINE: &str = "1С: Конфигурация \"ДемоКонфигурация\" (\"Демонстрационная конфигурация\"), выгрузка Конфигуратора, каталог src/cf, совместимость 8.3.24";
const ONEC_EXTENSION_LINE: &str = "1С: Расширение \"Расширение1\" (\"Доработки заказа\"), выгрузка Конфигуратора, каталог src/cfe/Расширение1, совместимость 8.3.24";

/// An explicitly configured `programming_language` is sent, also in a 1C project; without one, a
/// 1C root gives the extension's `1c` (and so does the built-in default). With a 1C root the
/// preamble carries the 1C section.
#[test]
fn exec_in_a_1c_project_sends_1c_and_the_1c_section() {
    for (one_c, configured, language) in [
        (false, Some("python"), "python"),
        (true, Some("python"), "python"),
        (true, None, "1c"),
        (false, None, "1c"),
    ] {
        let sb = Sandbox::new();
        if one_c {
            put_1c_project(&sb);
        }
        let server = MockServer::start();
        expect_budget(&server);
        server.expect_request(
            Expectation::post(&p("/conversations"))
                .json_body(
                    json!({"ui_language": "ru", "programming_language": language,
                                  "script_language": "ru", "title": null}),
                )
                .respond(MockResponse::json(
                    200,
                    &json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
                )),
        );
        expect_user_message(&server, SseBuilder::answer("u1", "a1", "Да.").into_bytes());
        expect_budget(&server);
        let mut cmd = sb.command(Some(&server.url()), true);
        if let Some(configured) = configured {
            cmd.env("NAPARNIK_PROGRAMMING_LANGUAGE", configured);
        }
        let r = run(cmd, &["exec", "Привет"]);
        assert_eq!(r.code, Some(0), "{one_c} {configured:?}: {}", r.stderr);
        server.verify();
        let sent = server.received()[created_at(&server) + 1].json();
        let content = sent["content"].as_str().unwrap();
        // The 1C section goes to the model in English (the root names are data).
        let section = "1C:Enterprise project. Found:\n\
             - Configuration \"ДемоКонфигурация\" (\"Демонстрационная конфигурация\"), Configurator dump, directory src/cf, compatibility 8.3.24\n\
             - Extension \"Расширение1\" (\"Доработки заказа\"), Configurator dump, directory src/cfe/Расширение1, compatibility 8.3.24\n\
             Rules for 1C:\n";
        assert_eq!(content.contains(section), one_c, "{content}");
        assert_eq!(
            content.contains("1C:Enterprise project"),
            one_c,
            "{content}"
        );
        // The 1C tools are offered only in a 1C project.
        let names: Vec<&str> = sent["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"read_file"), "{names:?}");
        for tool in [
            "bsl_outline",
            "form_outline",
            "metadata_list",
            "metadata_object",
        ] {
            assert_eq!(names.contains(&tool), one_c, "{one_c}: {names:?}");
        }
    }
}

#[test]
fn doctor_lists_the_1c_roots() {
    let sb = Sandbox::new();
    let r = run(sb.command(None, false), &["doctor"]);
    assert!(
        r.stdout.contains("1С: проект 1С не найден\n"),
        "{}",
        r.stdout
    );
    assert!(!r.stdout.contains("[[checks]]"), "{}", r.stdout);

    put_1c_project(&sb);
    let r = run(sb.command(None, false), &["doctor"]);
    let expected = format!("{ONEC_CONFIGURATION_LINE}\n{ONEC_EXTENSION_LINE}\n");
    assert!(r.stdout.contains(&expected), "{}", r.stdout);
    // The check for BSL Language Server is shown, not written.
    let block = "[[checks]]\nglob = \"**/*.bsl\"\ncommand = [";
    assert!(r.stdout.contains(block), "{}", r.stdout);
    assert!(!sb.config_dir().join("config.toml").exists());
}

/// `doctor` and `/status all`: one sandbox line (backend, state; the network rule only while the
/// sandbox works: without isolation a command has the network anyway). macOS has the Seatbelt
/// backend (active); elsewhere no backend is plugged in yet, so the state is "unavailable" unless
/// the settings switch it off.
#[test]
fn doctor_and_status_print_the_sandbox_line() {
    let sb = Sandbox::new();
    let label = "Песочница команд: ";
    let r = run(sb.command(None, false), &["doctor"]);
    let line = r
        .stdout
        .lines()
        .find(|l| l.starts_with(label))
        .unwrap_or_else(|| panic!("{}", r.stdout));
    // The backend of this OS: active where it works (bwrap on a Linux host that has it),
    // otherwise unavailable and commands run as before.
    let (backend, state) = line[label.len()..].split_once(", ").unwrap();
    if cfg!(target_os = "macos") {
        assert_eq!(line, "Песочница команд: seatbelt, включена, сеть запрещена");
    }
    assert!(
        state == "включена, сеть запрещена"
            || (state.starts_with("недоступна (")
                && state.ends_with("; команды выполняются без изоляции)")),
        "{line}"
    );
    // Only bwrap shows commands a part of the file system.
    let is_narrow = backend == "bwrap" && state.starts_with("включена");
    let listed = r.stdout.contains("\nКоманды видят только: ");
    assert_eq!(listed, is_narrow, "{}", r.stdout);

    std::fs::create_dir_all(sb.config_dir()).unwrap();
    std::fs::write(
        sb.config_dir().join("config.toml"),
        "[sandbox]\nmode = \"off\"\nnetwork = true\n",
    )
    .unwrap();
    let off = format!("{label}{backend}, выключена (sandbox.mode = \"off\")\n");
    let r = run(sb.command(None, false), &["doctor"]);
    assert!(r.stdout.contains(&off), "{}", r.stdout);

    let server = MockServer::start();
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "n\n/status all\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let off = format!("  Песочница  {backend}, выключена (sandbox.mode = \"off\")\n");
    let project = r.stdout.find("\nПроект\n").unwrap();
    let sandbox = r
        .stdout
        .find(&off)
        .unwrap_or_else(|| panic!("{}", r.stdout));
    assert!(sandbox > project, "{}", r.stdout);
}

#[test]
fn repl_status_lists_the_1c_roots() {
    let sb = Sandbox::new();
    put_1c_project(&sb);
    let server = MockServer::start();
    expect_budget(&server);
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "n\n/status\n/status all\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    assert!(
        r.stdout
            .contains("\n1С         конфигурация и расширение\n"),
        "{}",
        r.stdout
    );
    let root = |line: &str| line.trim_start_matches("1С: ").replacen(' ', "  ", 1);
    let expected = format!(
        "\n1С\n  {}\n  {}\n  Поддержка     конфигурация не на поддержке\n\n",
        root(ONEC_CONFIGURATION_LINE),
        root(ONEC_EXTENSION_LINE).replacen(' ', "   ", 1)
    );
    assert!(r.stdout.contains(&expected), "{expected}\n{}", r.stdout);
}

// ---------------------------------------------------------------- /loop in the line dialogue

/// The answer to a user message `user`: its echo, then the assistant `assistant` answers `text`.
fn text_round(user: &str, assistant: &str, text: &str) -> Vec<u8> {
    SseBuilder::new()
        .user_echo(user, None)
        .assistant_start(assistant, user)
        .text(assistant, text)
        .assistant_final(assistant, user, text, &[], "stop", None)
        .into_bytes()
}

/// `/loop` with an interval: wrong forms and forbidden tasks are refused, a new loop runs at once
/// as an ordinary turn (the message is the task), `/loop list` shows it, `/loop stop` ends it;
/// at the end of piped input the dialogue ends as before (the loop does not keep it alive).
#[test]
fn repl_loop_runs_at_once_lists_and_stops() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_create(&server);
    expect_user_message(&server, text_round("u1", "a1", "Двенадцать часов."));
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "n\n/loop 30s x\n/loop 5m /quit\n/loop 1m скажи время\n/loop list\n/loop stop 1\n/loop\n/help\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    for expected in [
        "Интервал 30s меньше минуты: допустимо от 1 минуты (1m) до 24 часов (24h)",
        "Команду /quit нельзя повторять в цикле",
        "Цикл 1: каждые 1 мин.",
        "[цикл 1, повтор 1] скажи время\n",
        "Двенадцать часов.",
        "Циклы:\n  1  каждые 1 мин  повторов: 1  следующий: через 0:",
        "Цикл 1 остановлен: по команде.",
        "Циклов нет.",
        "  /loop [интервал] <задача> повторять задачу",
    ] {
        assert!(r.stdout.contains(expected), "{expected}\n{}", r.stdout);
    }
    assert_user_message(&server, "скажи время");
    let sent = server.received()[created_at(&server) + 1].json();
    let tools = sent["tools"].to_string();
    assert!(
        !tools.contains("loop_next"),
        "a fixed loop offers no pacing tools"
    );
}

/// `/loop` without an interval: the message carries the instruction block, the pacing tools are
/// offered, the model's `loop_next(5)` is clamped to 60 s (and it is told so) and the loop waits;
/// a model that calls `loop_stop` ends its loop.
#[test]
fn repl_self_paced_loop_uses_loop_next_and_loop_stop() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_create(&server);
    expect_user_message(
        &server,
        first_round(
            "u1",
            "a1",
            &[(
                "c1",
                "loop_next",
                r#"{"delay_seconds": 5, "reason": "подождать сборку"}"#,
            )],
        ),
    );
    expect_tool_message(
        &server,
        "a1",
        client_round("a1", &[("t1", "c1", "loop_next", "ok")], "a2", &[], "Жду."),
    );
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "n\n/loop проверь сборку\n/loop list\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let sent = server.received()[created_at(&server) + 1].json();
    let content = sent["content"].as_str().unwrap();
    assert!(
        content.matches("проверь сборку").count() == 1
            && content.ends_with(
                "/loop проверь сборку\n\n[naparnik command]\n\
                 [This task runs in a loop, run 1. Before you end the turn, call \
                 loop_next(delay_seconds, reason) to be woken again in delay_seconds seconds (60 to 3600), \
                 or loop_stop(reason) to end the loop. If you call neither, the loop stops.]"
            ),
        "{content}"
    );
    let tools = sent["tools"].to_string();
    assert!(
        tools.contains("\"loop_next\"") && tools.contains("\"loop_stop\""),
        "{tools}"
    );
    let results = tool_message(&server, 2, "a1");
    assert_eq!((results[0].0.as_str(), results[0].1.as_str()), ("c1", "ok"));
    assert_eq!(
        text_of(&results[0].2),
        "Next run in 60 s (5 s asked; 60 to 3600 allowed)."
    );
    assert!(
        r.stdout.contains("[цикл 1, повтор 1] проверь сборку\n"),
        "{}",
        r.stdout
    );
    assert!(
        r.stdout
            .contains("  1  сам  повторов: 1  следующий: через "),
        "{}",
        r.stdout
    );
    assert!(!r.stdout.contains("остановлен"), "{}", r.stdout);

    // The model ends the loop.
    let server = MockServer::start();
    expect_create(&server);
    expect_user_message(
        &server,
        first_round(
            "u1",
            "a1",
            &[("c1", "loop_stop", r#"{"reason": "готово"}"#)],
        ),
    );
    expect_tool_message(
        &server,
        "a1",
        client_round("a1", &[("t1", "c1", "loop_stop", "ok")], "a2", &[], "Всё."),
    );
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "/loop проверь сборку\n/loop\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    assert!(
        r.stdout
            .contains("Цикл 1 остановлен: модель закончила цикл: готово.\n"),
        "{}",
        r.stdout
    );
    assert!(r.stdout.contains("Циклов нет."), "{}", r.stdout);
}

#[test]
fn project_settings_first_start_remembers_no_and_reasks_on_new_file() {
    let sb = Sandbox::new();
    let project = sb.tmp.path().join("Проект с пробелом");
    std::fs::create_dir(&project).unwrap();
    let server = MockServer::start();
    let start = |input: &str| {
        let mut cmd = sb.command(Some(&server.url()), true);
        cmd.current_dir(&project);
        let r = run_with_stdin(cmd, &["--no-tui"], input);
        assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
        format!("{}\n{}", r.stderr, r.stdout)
    };
    let first = start("n\n/quit\n");
    for part in [
        "Проект с пробелом",
        "Да, доверять",
        "Продолжить без доверия",
        "Выйти",
    ] {
        assert!(first.contains(part), "{first}");
    }
    assert_eq!(std::fs::read_dir(&project).unwrap().count(), 0);
    assert!(!start("/quit\n").contains("Да, доверять"));
    std::fs::create_dir(project.join(".workmate")).unwrap();
    let file = naparnik_core::config::project_config_file(&project);
    std::fs::write(&file, "").unwrap();
    assert!(start("n\n/quit\n").contains("Да, доверять"));
    std::fs::write(&file, "[permissions]\nallow = [\"edit_file\"]\n").unwrap();
    assert!(start("y\n/quit\n").contains("permissions.allow"));
    assert!(!start("/quit\n").contains("Да, доверять"));
}

// ---------------------------------------------------------------- /init, /review, /commit

mod prompt_commands {
    use super::*;
    use naparnik_core::slash::{Command as Slash, parse};

    fn message(line: &str) -> String {
        let prompt = match parse(line) {
            Some(Slash::Prompt(message)) => Some(message),
            _ => None,
        };
        prompt.unwrap()
    }

    /// The content of every user message the server got.
    fn user_texts(server: &MockServer) -> Vec<String> {
        server
            .received()
            .iter()
            .filter(|r| r.path.ends_with("/messages"))
            .filter_map(|r| {
                let body = r.json();
                (body["role"] == "user").then(|| body["content"].as_str().unwrap().to_owned())
            })
            .collect()
    }

    #[test]
    fn exec_review_changes_no_files_even_in_full_auto() {
        let sb = Sandbox::new();
        let server = MockServer::start();
        let edit = SseBuilder::new()
            .user_echo("u1", None)
            .assistant_start("a1", "u1")
            .assistant_final(
                "a1",
                "u1",
                "",
                &[("c1", "write_file", r#"{"path":"note.txt","content":"x"}"#)],
                "tool_calls",
                None,
            )
            .into_bytes();
        let done = SseBuilder::new()
            .tool_message("t1", "a1", "c1", "write_file", "rejected", None)
            .assistant_start("a2", "t1")
            .assistant_final("a2", "t1", "Замечаний нет.", &[], "stop", None)
            .into_bytes();
        expect_budget(&server);
        expect_create(&server);
        expect_user_message(&server, edit);
        expect_tool_message(&server, "a1", done);
        expect_budget(&server);
        let r = run(
            sb.command(Some(&server.url()), true),
            &["exec", "--mode", "full-auto", "/review main"],
        );
        assert_eq!(r.code, Some(2), "{}", r.stderr);
        server.verify();
        assert!(!sb.tmp.path().join("project").join("note.txt").exists());
        let sent = user_texts(&server);
        assert_eq!(sent.len(), 1, "{sent:?}");
        // One message, the typed line and the instruction; the first one of the conversation, so
        // the program names Russian.
        let review = message("/review main");
        let expected = format!("</naparnik_env>\n\n{review}\n\n(Reply in Russian.)");
        assert!(sent[0].ends_with(&expected), "{}", sent[0]);
    }

    #[test]
    fn the_line_dialogue_sends_the_instruction_and_lists_the_typed_line() {
        let sb = Sandbox::new();
        let server = MockServer::start();
        expect_create(&server);
        expect_user_message(&server, SseBuilder::answer("u1", "a1", "ок").into_bytes());
        expect_budget(&server);
        let r = run_with_stdin(
            sb.command(Some(&server.url()), true),
            &["--no-tui"],
            "n\n/help\n/commit поправил тесты\n/quit\n",
        );
        assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
        server.verify();
        for usage in ["/init", "/review [ветка|коммит]", "/commit [указание]"] {
            assert!(r.stdout.contains(usage), "{usage}: {}", r.stdout);
        }
        let sent = user_texts(&server);
        assert_eq!(sent.len(), 1, "{sent:?}");
        let commit = message("/commit поправил тесты");
        assert!(sent[0].ends_with(&format!("{commit}\n\n(Reply in Russian.)")));
        assert!(!r.stdout.contains("[naparnik command]"), "{}", r.stdout);

        let list = run(sb.command(Some(&server.url()), true), &["sessions"]);
        assert!(
            list.stdout.contains("/commit поправил тесты"),
            "{}",
            list.stdout
        );
        assert!(!list.stdout.contains("naparnik command"), "{}", list.stdout);
    }
}
