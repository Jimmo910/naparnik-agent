//! End-to-end: the `.workmate` directories of the EDT Naparnik plugin with the real `naparnik`
//! binary against the scripted mock server. Every run has its own temporary home
//! (`NAPARNIK_WORKMATE_HOME`, also `HOME`/`USERPROFILE`, so the user's `~/.workmate` is a fake
//! one on every OS), config, data and project directories: the real home is never read or
//! written.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder, split_every};
use serde_json::{Value, json};

const FAKE_KEY: &str = "fake-key-workmate-5b1e";
const CONV: &str = "11111111-2222-3333-4444-555555555555";

const PLAN: &str = "Придуманная для теста команда, задача: \"{{ARGUMENTS}}\"\n\nВторой абзац:\n\
                    1. Пункт";
const DEMO: &str = "---\nname: demo-navyk\ndisplay_name: Демо-навык\ndescription: Придуманный \
                    навык для теста.\n---\n\n# Демо-навык\n\nНомер строки: ${line}.\n";

struct Sandbox {
    tmp: tempfile::TempDir,
}

impl Sandbox {
    /// A project (with `.git`) and a home whose `.workmate` has the invented command
    /// `commands/план.md` and skill `skills/demo-navyk/SKILL.md`.
    fn new() -> Self {
        let sb = Self {
            tmp: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(sb.project().join(".git")).unwrap();
        write(&sb.home().join(".workmate/commands/план.md"), PLAN);
        write(
            &sb.home().join(".workmate/skills/demo-navyk/SKILL.md"),
            DEMO,
        );
        sb
    }

    fn home(&self) -> PathBuf {
        self.tmp.path().join("home")
    }

    fn project(&self) -> PathBuf {
        self.tmp.path().join("project")
    }

    fn command(&self, base_url: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_naparnik"));
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("NAPARNIK_") {
                cmd.env_remove(&name);
            }
        }
        cmd.current_dir(self.project())
            .env("NAPARNIK_CONFIG_DIR", self.tmp.path().join("config"))
            .env("NAPARNIK_DATA_DIR", self.tmp.path().join("data"))
            .env("HOME", self.home())
            .env("USERPROFILE", self.home())
            // The user level: `directories` ignores `HOME`/`USERPROFILE` on Windows.
            .env("NAPARNIK_WORKMATE_HOME", self.home())
            .env("XDG_CONFIG_HOME", self.home().join(".config"))
            .env("NAPARNIK_BASE_URL", base_url)
            .env("NAPARNIK_API_KEY", FAKE_KEY)
            // Keeps the proxy settings of this computer out.
            .env("HTTPS_PROXY", "")
            .stdin(Stdio::null());
        cmd
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn finish(output: Output) -> Run {
    Run {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

fn run(mut cmd: Command, args: &[&str]) -> Run {
    finish(cmd.args(args).output().unwrap())
}

fn run_with_stdin(mut cmd: Command, args: &[&str], input: &str) -> Run {
    let mut child = cmd
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    finish(child.wait_with_output().unwrap())
}

fn p(rest: &str) -> String {
    format!("/public/v1{rest}")
}

/// A turn of `exec`: budget, create, one answer, budget.
fn expect_turn(server: &MockServer) {
    let budget = json!({"limits": {"sliding_5h": {"used_percent": 1.0, "resets_at": null},
                                   "weekly": {"used_percent": 1.0, "resets_at": null}}});
    server
        .expect_request(Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget)));
    server.expect_request(
        Expectation::post(&p("/conversations")).respond(MockResponse::json(
            200,
            &json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
        )),
    );
    let sse = SseBuilder::answer("u1", "a1", "Готово.").into_bytes();
    server.expect_request(
        Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
            .json_body_contains(json!({"parent_uuid": null, "role": "user"}))
            .respond(MockResponse::sse_chunks(
                split_every(&sse, 61),
                Duration::from_millis(1),
            )),
    );
    server
        .expect_request(Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget)));
}

/// The first user message the binary sent.
fn first_message(server: &MockServer) -> Value {
    server
        .received()
        .into_iter()
        .find(|r| r.method == "POST" && r.path.ends_with("/messages"))
        .expect("no message was sent")
        .json()
}

/// The message of a command or skill: the typed line, which names the session, then its body.
fn invoked(line: &str, body: &str) -> String {
    format!("{line}\n\n[naparnik command]\n{body}")
}

/// The user's text after the preamble.
fn user_text(message: &Value) -> String {
    let content = message["content"].as_str().unwrap();
    let (_, text) = content.split_once("</naparnik_env>\n\n").unwrap();
    text.to_owned()
}

fn tools(message: &Value) -> Vec<String> {
    message["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

/// Every file and directory under `dir` with the file bytes.
fn tree(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.insert(path.clone(), None);
                stack.push(path);
            } else {
                out.insert(path.clone(), Some(std::fs::read(&path).unwrap()));
            }
        }
    }
    out
}

/// `/план сделать X` sends the expanded file; the first request carries the project
/// `WORKMATE.md`, the skills section and the `skill` tool; nothing is created in any `.workmate`.
#[test]
fn exec_expands_a_cyrillic_command_and_reads_the_rules() {
    let sb = Sandbox::new();
    write(
        &sb.project().join(".workmate/WORKMATE.md"),
        "Правила проекта: отвечай кратко.",
    );
    write(&sb.project().join("AGENTS.md"), "Общие правила агентов.");
    let home_before = tree(&sb.home().join(".workmate"));
    let project_before = tree(&sb.project().join(".workmate"));
    let server = MockServer::start();
    expect_turn(&server);
    let r = run(sb.command(&server.url()), &["exec", "/план сделать X"]);
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let message = first_message(&server);
    let plan = PLAN.replace("{{ARGUMENTS}}", "сделать X");
    assert_eq!(user_text(&message), invoked("/план сделать X", &plan));
    let content = message["content"].as_str().unwrap();
    let agents = content.find("Общие правила агентов.").unwrap();
    let rules = content.find("Правила проекта: отвечай кратко.").unwrap();
    assert!(
        agents < rules,
        "AGENTS.md goes before .workmate/WORKMATE.md"
    );
    assert!(content.contains("- demo-navyk: Придуманный навык для теста."));
    assert!(content.contains("Tool names in .workmate skills and commands: Read = read_file"));
    assert!(tools(&message).contains(&"skill".to_owned()));
    assert_eq!(tree(&sb.home().join(".workmate")), home_before);
    assert_eq!(tree(&sb.project().join(".workmate")), project_before);
    assert!(!sb.home().join(".workmate/WORKMATE.md").exists());
    assert!(!r.stderr.contains("NAPARNIK.md"), "{}", r.stderr);
}

const LEGACY_WARNING: &str =
    "NAPARNIK.md больше не читается, перенесите правила в AGENTS.md или .workmate/WORKMATE.md";

/// `NAPARNIK.md` is read on no level (the config directory, the project root, a directory on
/// the way to the cwd): its text is not sent; one warning names all of them, in `exec` and in
/// `doctor`; without such files there is none.
#[test]
fn naparnik_md_is_not_read_and_one_warning_names_the_files() {
    let sb = Sandbox::new();
    let sub = sb.project().join("sub");
    write(&sb.project().join("AGENTS.md"), "правила агентов");
    let doctor = || {
        let mut cmd = sb.command("http://127.0.0.1:9");
        cmd.env_remove("NAPARNIK_API_KEY");
        run(cmd, &["doctor"])
    };
    assert!(!doctor().stdout.contains("NAPARNIK.md"));
    let files = [
        sb.tmp.path().join("config").join("NAPARNIK.md"),
        sb.project().join("NAPARNIK.md"),
        sub.join("NAPARNIK.md"),
    ];
    for (n, file) in files.iter().enumerate() {
        write(file, &format!("LEGACY-MARKER-{n}"));
    }
    let server = MockServer::start();
    expect_turn(&server);
    let mut cmd = sb.command(&server.url());
    cmd.current_dir(&sub);
    let r = run(cmd, &["exec", "привет"]);
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let content = first_message(&server)["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(content.contains("правила агентов"), "{content}");
    assert!(!content.contains("LEGACY-MARKER"), "{content}");
    assert_eq!(r.stderr.matches(LEGACY_WARNING).count(), 1, "{}", r.stderr);
    let line = r
        .stderr
        .lines()
        .find(|l| l.contains(LEGACY_WARNING))
        .unwrap();
    for file in &files {
        assert!(line.contains(&file.display().to_string()), "{line}");
    }
    let out = doctor().stdout;
    assert_eq!(out.matches(LEGACY_WARNING).count(), 1, "{out}");
}

/// A skill by `--skill`/`--params` and by `/id`: its body, then the task.
#[test]
fn exec_sends_a_skill_body_with_its_parameters() {
    let sb = Sandbox::new();
    let body = "# Демо-навык\n\nНомер строки: 7.\n\nпосмотри модуль";
    let server = MockServer::start();
    expect_turn(&server);
    let r = run(
        sb.command(&server.url()),
        &[
            "exec",
            "--skill",
            "demo-navyk",
            "--params",
            "line=7",
            "посмотри модуль",
        ],
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    let line = "/demo-navyk line=7 -- посмотри модуль";
    let sent = invoked(line, body);
    assert_eq!(user_text(&first_message(&server)), sent);

    let server = MockServer::start();
    expect_turn(&server);
    let r = run(sb.command(&server.url()), &["exec", line]);
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    assert_eq!(user_text(&first_message(&server)), sent);
}

#[test]
fn exec_keeps_double_dashes_inside_a_parameter_and_the_task_separate() {
    let sb = Sandbox::new();
    write(
        &sb.home().join(".workmate/skills/demo-navyk/SKILL.md"),
        &DEMO.replace("${line}", "${line} (${text})"),
    );
    let server = MockServer::start();
    expect_turn(&server);
    let params = "text=login -- urgent;line=7";
    let task = "explain git diff --";
    let r = run(
        sb.command(&server.url()),
        &["exec", "--skill", "demo-navyk", "--params", params, task],
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let line = format!("/demo-navyk {params} -- {task}");
    let body = format!("# Демо-навык\n\nНомер строки: 7 (login -- urgent).\n\n{task}");
    assert_eq!(user_text(&first_message(&server)), invoked(&line, &body));
}

/// A missing `${line}`: an error naming it, nothing is sent, exit code 1.
#[test]
fn exec_refuses_a_skill_without_its_variables() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let budget = json!({"limits": {"sliding_5h": null, "weekly": null}});
    // The budget may or may not be fetched before the task is refused.
    server.expect_any_order(
        Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget)),
    );
    let r = run(sb.command(&server.url()), &["exec", "/demo-navyk посмотри"]);
    let _ = server.try_verify();
    assert_eq!(r.code, Some(1), "{}\n{}", r.stdout, r.stderr);
    assert!(r.stderr.contains("${line}"), "{}", r.stderr);
    assert!(
        !server
            .received()
            .iter()
            .any(|r| r.path.ends_with("/messages")),
        "a message was sent"
    );
}

/// `!tool(...)` of a user skill runs `read_file` before sending; the same skill in the project's
/// `.workmate` of an untrusted project runs nothing (a note and a warning).
#[test]
fn exec_runs_the_tools_of_a_user_skill_but_not_of_an_untrusted_project_skill() {
    let sb = Sandbox::new();
    write(&sb.project().join("notes.txt"), "строка из файла");
    for base in [sb.home(), sb.project()] {
        let dir = if base == sb.home() { "u" } else { "p" };
        let skill = base.join(".workmate/skills").join(dir);
        write(&skill.join("SKILL.md"), "Файл:\n!tool('read')\nконец");
        write(
            &skill.join("tools/read.json"),
            r#"{"name": "Read", "arguments": {"path": "notes.txt"}}"#,
        );
    }
    let server = MockServer::start();
    expect_turn(&server);
    let r = run(sb.command(&server.url()), &["exec", "/u"]);
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    let text = user_text(&first_message(&server));
    assert!(text.starts_with(&invoked("/u", "Файл:\n")), "{text}");
    assert!(text.contains("строка из файла"), "{text}");
    assert!(text.ends_with("\nконец"), "{text}");

    let server = MockServer::start();
    expect_turn(&server);
    let r = run(sb.command(&server.url()), &["exec", "/p"]);
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    let body = "Файл:\n[tool Read is not available in naparnik]\nконец";
    assert_eq!(user_text(&first_message(&server)), invoked("/p", body));
    assert!(r.stderr.contains("проект не доверенный"), "{}", r.stderr);
}

/// The line dialogue: `/help` lists the workmate command and skill after the built-in ones,
/// `/план` sends the expansion and shows its first line.
#[test]
fn repl_lists_and_runs_workmate_commands() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&p("/conversations")).respond(MockResponse::json(
            200,
            &json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
        )),
    );
    let sse = SseBuilder::answer("u1", "a1", "План готов.").into_bytes();
    server.expect_request(
        Expectation::post(&p(&format!("/conversations/{CONV}/messages"))).respond(
            MockResponse::sse_chunks(vec![sse], Duration::from_millis(1)),
        ),
    );
    server.expect_request(Expectation::get(&p("/budget")).respond(MockResponse::json(
        200,
        &json!({"limits": {"sliding_5h": null, "weekly": null}}),
    )));
    let r = run_with_stdin(
        sb.command(&server.url()),
        &["--no-tui"],
        "n\n/help\n/план сделать X\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let help = r.stdout.find("Команды .workmate:").expect(&r.stdout);
    assert!(r.stdout.find("/quit").unwrap() < help, "{}", r.stdout);
    assert!(r.stdout.contains("/план"), "{}", r.stdout);
    assert!(
        r.stdout
            .contains("(пользователь) Придуманная для теста команда"),
        "{}",
        r.stdout
    );
    assert!(r.stdout.contains("/demo-navyk"), "{}", r.stdout);
    assert!(r.stdout.contains("План готов."), "{}", r.stdout);
    let plan = PLAN.replace("{{ARGUMENTS}}", "сделать X");
    assert_eq!(
        user_text(&first_message(&server)),
        invoked("/план сделать X", &plan)
    );
    // The session is named by what was typed.
    let list = run(sb.command(&server.url()), &["sessions"]);
    assert!(list.stdout.contains("/план сделать X"), "{}", list.stdout);
}

/// `doctor` lists the rule files and the levels; `[workmate] enabled = false` switches all of
/// it off (no skill tool, no command, no rules file).
#[test]
fn doctor_lists_the_levels_and_the_switch_turns_everything_off() {
    let sb = Sandbox::new();
    write(&sb.home().join(".workmate/WORKMATE.md"), "мои правила");
    // Without a key `doctor` sends nothing.
    let doctor = || {
        let mut cmd = sb.command("http://127.0.0.1:9");
        cmd.env_remove("NAPARNIK_API_KEY");
        run(cmd, &["doctor"])
    };
    let r = doctor();
    let home_rules = sb.home().join(".workmate").join("WORKMATE.md");
    assert!(
        r.stdout.contains(&format!(
            "Правила: {} (WORKMATE.md, пользователь, 11 симв.)",
            home_rules.display()
        )),
        "{}",
        r.stdout
    );
    assert!(
        r.stdout.contains(".workmate (рабочая область): не задана"),
        "{}",
        r.stdout
    );
    assert!(
        r.stdout.contains("Команды .workmate: /план (пользователь)"),
        "{}",
        r.stdout
    );

    write(
        &sb.tmp.path().join("config/config.toml"),
        "[workmate]\nenabled = false\n",
    );
    let r = doctor();
    assert!(
        r.stdout
            .contains("выключено настройкой [workmate] enabled = false"),
        "{}",
        r.stdout
    );
    assert!(!r.stdout.contains("WORKMATE.md"), "{}", r.stdout);
    let server = MockServer::start();
    expect_turn(&server);
    let r = run(sb.command(&server.url()), &["exec", "/план сделать X"]);
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    let message = first_message(&server);
    assert_eq!(user_text(&message), "/план сделать X");
    assert!(!tools(&message).contains(&"skill".to_owned()));
    assert!(!message["content"].as_str().unwrap().contains("мои правила"));
}

/// The workspace level comes from `--workmate-workspace` and wins over the user's level.
#[test]
fn the_workspace_flag_adds_a_level() {
    let sb = Sandbox::new();
    let ws = sb.tmp.path().join("ws");
    write(
        &ws.join(".workmate/commands/план.md"),
        "план рабочей области: {{ARGUMENTS}}",
    );
    let server = MockServer::start();
    expect_turn(&server);
    let r = run(
        sb.command(&server.url()),
        &[
            "--workmate-workspace",
            ws.to_str().unwrap(),
            "exec",
            "/план X",
        ],
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    assert_eq!(
        user_text(&first_message(&server)),
        invoked("/план X", "план рабочей области: X")
    );
}

/// `NAPARNIK_WORKMATE_HOME` names the user level: with `HOME` and `USERPROFILE` pointing at an
/// empty directory, the command of the variable's `.workmate` is still found.
#[test]
fn the_workmate_home_variable_names_the_user_level() {
    let sb = Sandbox::new();
    let other = sb.tmp.path().join("other-home");
    std::fs::create_dir_all(&other).unwrap();
    let server = MockServer::start();
    expect_turn(&server);
    let mut cmd = sb.command(&server.url());
    cmd.env("HOME", &other).env("USERPROFILE", &other);
    let r = run(cmd, &["exec", "/план сделать X"]);
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    let plan = PLAN.replace("{{ARGUMENTS}}", "сделать X");
    assert_eq!(
        user_text(&first_message(&server)),
        invoked("/план сделать X", &plan)
    );
}

/// Text before ` -- ` (or `--params`) that is not `key=value`: an error naming the piece,
/// nothing is sent, exit code 1.
#[test]
fn exec_refuses_parameters_that_are_not_key_value() {
    let sb = Sandbox::new();
    for args in [
        &[
            "exec",
            "--skill",
            "demo-navyk",
            "--params",
            "line",
            "посмотри",
        ][..],
        &["exec", "/demo-navyk line=7;строка -- посмотри"][..],
    ] {
        let server = MockServer::start();
        let budget = json!({"limits": {"sliding_5h": null, "weekly": null}});
        server.expect_any_order(
            Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget)),
        );
        let r = run(sb.command(&server.url()), args);
        let _ = server.try_verify();
        assert_eq!(r.code, Some(1), "{args:?}\n{}\n{}", r.stdout, r.stderr);
        let piece = if args.len() > 2 {
            "\"line\""
        } else {
            "\"строка\""
        };
        assert!(r.stderr.contains(piece), "{args:?}\n{}", r.stderr);
        assert!(
            !server
                .received()
                .iter()
                .any(|r| r.path.ends_with("/messages")),
            "a message was sent"
        );
    }
}

/// A whole line-dialogue session with rule files at every level, a workspace command, a user
/// command and a user skill whose `!tool(...)` reads a project file leaves the home, the
/// workspace and the project byte for byte as they were.
#[test]
fn a_session_changes_nothing_in_home_workspace_and_project() {
    let sb = Sandbox::new();
    let ws = sb.tmp.path().join("ws");
    write(
        &sb.home().join(".workmate/WORKMATE.md"),
        "правила пользователя",
    );
    write(&ws.join(".workmate/WORKMATE.md"), "правила области");
    write(
        &ws.join(".workmate/commands/obl.md"),
        "из области: {{ARGUMENTS}}",
    );
    write(
        &sb.project().join(".workmate/WORKMATE.md"),
        "правила проекта",
    );
    write(&sb.project().join("AGENTS.md"), "правила агентов");
    write(&sb.project().join("notes.txt"), "строка из файла");
    let skill = sb.home().join(".workmate/skills/u");
    write(&skill.join("SKILL.md"), "Файл:\n!tool('read')\nконец");
    write(
        &skill.join("tools/read.json"),
        r#"{"name": "Read", "arguments": {"path": "notes.txt"}}"#,
    );
    let snapshot = || [tree(&sb.home()), tree(&ws), tree(&sb.project())];
    let before = snapshot();

    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&p("/conversations")).respond(MockResponse::json(
            200,
            &json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
        )),
    );
    let budget = json!({"limits": {"sliding_5h": null, "weekly": null}});
    for (user, assistant) in [("u1", "a1"), ("u2", "a2"), ("u3", "a3")] {
        let sse = SseBuilder::answer(user, assistant, "Готово.").into_bytes();
        server.expect_request(
            Expectation::post(&p(&format!("/conversations/{CONV}/messages"))).respond(
                MockResponse::sse_chunks(vec![sse], Duration::from_millis(1)),
            ),
        );
        server.expect_request(
            Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget)),
        );
    }
    let r = run_with_stdin(
        sb.command(&server.url()),
        &["--workmate-workspace", ws.to_str().unwrap(), "--no-tui"],
        "n\n/план сделать X\n/obl Y\n/u\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let messages: Vec<String> = server
        .received()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path.ends_with("/messages"))
        .map(|r| r.json()["content"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(messages.len(), 3, "{messages:?}");
    for rules in ["правила пользователя", "правила области", "правила проекта"]
    {
        assert!(messages[0].contains(rules), "{rules}: {}", messages[0]);
    }
    assert!(messages[1].contains("из области: Y"), "{}", messages[1]);
    assert!(
        messages[2].contains("Файл:\n") && messages[2].contains("строка из файла"),
        "{}",
        messages[2]
    );
    assert_eq!(snapshot(), before);
}

/// `/agents`, `/help` and `doctor` name the agents of the user; those of a project
/// that is not trusted do not count, with one warning.
#[test]
fn agents_from_files_are_listed_and_an_untrusted_project_has_none() {
    let sb = Sandbox::new();
    let agent = "---\ndescription: Смотрит код\n---\nИщи ошибки.";
    write(&sb.home().join(".workmate/agents/ревьюер.md"), agent);
    write(&sb.project().join(".workmate/agents/чужой.md"), agent);
    let line = "  ревьюер (пользователь, research) - Смотрит код\n";
    let untrusted = "агенты проекта не действуют";

    let mut cmd = sb.command("http://127.0.0.1:9");
    cmd.env_remove("NAPARNIK_API_KEY");
    let doctor = run(cmd, &["doctor"]).stdout;
    let row = "Агенты .workmate: ревьюер (пользователь, research)\n";
    assert!(doctor.contains(row), "{doctor}");
    assert_eq!(doctor.matches(untrusted).count(), 1, "{doctor}");

    let server = MockServer::start();
    let r = run_with_stdin(
        sb.command(&server.url()),
        &["--no-tui"],
        "n\n/agents\n/help\n/agents run чужой посмотри\n/quit\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    assert_eq!(r.stdout.matches(line).count(), 2, "{}", r.stdout);
    assert!(
        r.stdout.contains("Нет агента чужой. Есть: ревьюер\n"),
        "{}",
        r.stdout
    );
    let shown = format!("{}{}", r.stdout, r.stderr);
    assert_eq!(shown.matches(untrusted).count(), 1, "{shown}");
}

/// The program gives the loader the list of its path guard: rules linked into a home secret are
/// not read, with the warning of secret files. Unix: Windows has no links to make here, and its
/// home does not come from the environment.
#[cfg(unix)]
#[test]
fn rules_linked_into_a_home_secret_are_not_sent() {
    let sb = Sandbox::new();
    let secret = sb.home().join(".claude/CLAUDE.md");
    write(&secret, "private-notes-4f1c");
    std::os::unix::fs::symlink(&secret, sb.home().join(".workmate/WORKMATE.md")).unwrap();
    let server = MockServer::start();
    expect_turn(&server);
    let r = run(sb.command(&server.url()), &["exec", "сделай X"]);
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    assert!(r.stderr.contains("файл с секретами"), "{}", r.stderr);
    // The rules would be in the preamble: the whole message is looked at.
    let sent = first_message(&server).to_string();
    assert!(!sent.contains("private-notes-4f1c"), "{sent}");
}
