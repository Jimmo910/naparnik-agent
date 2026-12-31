//! Headless Windows ConPTY integration test against the local synthetic API server.
//! Windows CI runs the timing measurements separately from the required tests.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder};
use serde_json::{Value, json};
use tokio::sync::Notify;

const KEY: &str = "fake-key-conpty";
const CONV: &str = "00000000-0000-4000-8000-000000000026";
const PARAGRAPH: &str =
    "smoke-begin alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo smoke-tail";

#[test]
fn live_response_reflows_and_normal_exit_restores_the_console() {
    let tmp = tempfile::tempdir().expect("temporary ConPTY test root");
    let server = MockServer::start();
    let gate = Arc::new(Notify::new());
    expect_stream(&server, Arc::clone(&gate));
    let scenario = json!({
        "offer": "Прикрепить файл my scan.pdf к вопросу?",
        "refused": "текст не принят",
    });
    passes(tmp.path(), &server.url(), &gate, &scenario);
    server.verify();
    let requests = server.received();
    let mut messages = requests
        .iter()
        .filter(|r| r.method == "POST" && r.path.ends_with("/messages"));
    let message = messages
        .next()
        .expect("one user message reached the mock")
        .json();
    assert!(messages.next().is_none(), "a paste sent another message");
    let serialized = message.to_string();
    assert!(serialized.contains("check-reflow"));
    assert!(!serialized.contains("draft-keep"));
    assert!(!serialized.contains("draft-keXep"));
}

#[test]
#[ignore = "timing measurement, run separately in Windows CI"]
fn fast_typing_during_a_light_answer() {
    measure_typing(false, "ок", 30);
}

#[test]
#[ignore = "timing measurement, run separately in Windows CI"]
fn fast_typing_during_a_heavy_answer() {
    measure_typing(true, "ок", 30);
}

#[test]
#[ignore = "timing measurement, run separately in Windows CI"]
fn fast_typing_during_a_light_answer_long_word() {
    measure_typing(false, "привет", 30);
}

#[test]
#[ignore = "timing measurement, run separately in Windows CI"]
fn fast_typing_during_a_heavy_answer_long_word() {
    measure_typing(true, "привет", 30);
}

#[test]
#[ignore = "timing measurement, run separately in Windows CI"]
fn fast_typing_during_burst_confirmation() {
    // A short response keeps the confirmation prompts on screen throughout the turn.
    measure_typing(false, "привет", 10);
}

/// Each idle trial starts a stream. Measure both Enter delays in it and
/// take queued messages back before the model can receive them.
fn measure_typing(heavy: bool, word: &str, step_ms: u32) {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    const TURNS: usize = 20;
    let load = if heavy { "heavy" } else { "light" };
    let tmp = tempfile::tempdir().expect("temporary ConPTY test root");
    let server = MockServer::start();
    expect_conversation(&server);
    for turn in 1..=TURNS {
        expect_typing_answer(&server, turn, heavy);
        expect_budget(&server);
    }
    let scenario = json!({
        "typing": TURNS, "load": load, "word": word, "stepMs": step_ms,
        "queue": "В очереди: ",
        "retry": "Проверьте сообщение.",
        "title": TITLE, "working": "project - Напарник (работает)"
    });
    passes(tmp.path(), &server.url(), &Notify::new(), &scenario);
    server.verify();

    // Exactly one POST per turn, with the complete idle word.
    let requests = server.received();
    let messages = requests
        .iter()
        .filter(|r| r.path.ends_with("/messages"))
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), TURNS);
    for (index, request) in messages.into_iter().enumerate() {
        let body = request.json();
        let content = body["content"].as_str().expect("user text");
        let text = content
            .rsplit_once("</naparnik_env>\n\n")
            .map_or(content, |(_, s)| s);
        assert_eq!(text, word, "turn {}", index + 1);
    }
}

fn expect_typing_answer(server: &MockServer, turn: usize, heavy: bool) {
    let (parts, delay_ms) = if heavy { (360, 12) } else { (150, 30) };
    let parent = (turn > 1).then(|| format!("a{}", turn - 1));
    let user = format!("u{turn}");
    let answer = format!("a{turn}");
    let mut text = format!("live-{turn}- ");
    let prefix = SseBuilder::new()
        .user_echo(&user, parent.as_deref())
        .assistant_start(&answer, &user)
        .text(&answer, &text);
    let mut chunks = vec![prefix.into_bytes()];
    for n in 1..=parts {
        // Repeat the turn marker as the beginning scrolls off screen.
        let part = if heavy {
            format!("\n\nlive-{turn}- **Batch {n}** with `sum = left + right` and *two inputs*.")
        } else {
            "go ".to_owned()
        };
        text.push_str(&part);
        chunks.push(SseBuilder::new().text(&answer, &part).into_bytes());
    }
    let end = format!("\n\ndone-{turn}-");
    text.push_str(&end);
    chunks.push(
        SseBuilder::new()
            .assistant_final(&answer, &user, &text, &[], "stop", Some(&end))
            .into_bytes(),
    );
    server.expect_request(
        Expectation::post(&format!("/public/v1/conversations/{CONV}/messages"))
            .json_body_contains(json!({"role": "user", "parent_uuid": parent}))
            .respond(MockResponse::sse_chunks(
                chunks,
                Duration::from_millis(delay_ms),
            )),
    );
}

/// A start that waits for nothing shows its first frame sooner, one that waits for a server later.
const FIRST_FRAME_MS: u64 = 1000;
/// A busy computer may hold up one start; a wait of the program holds up every one.
const ATTEMPTS: usize = 3;

/// The API server takes connections and never answers: a start that waited for an answer would show no
/// frame in the 10 s of the driver.
#[test]
fn the_session_appears_right_after_the_trust_answer() {
    let silent = TcpListener::bind("127.0.0.1:0").expect("silent API server");
    let url = format!("http://{}", silent.local_addr().expect("its address"));
    let tmp = tempfile::tempdir().expect("temporary ConPTY test root");
    for split in [false, true] {
        let in_time = (1..=ATTEMPTS).any(|attempt| {
            let root = tmp.path().join(format!("split-{split}-{attempt}"));
            fs::create_dir(&root).expect("root of one project");
            // The second start finds the answer of the first.
            [true, false].into_iter().all(|question| {
                let run = json!({"startup": true, "question": question, "split": split});
                let log = passes(&root, &url, &Notify::new(), &run);
                first_frame_ms(&log) <= FIRST_FRAME_MS
            })
        });
        assert!(
            in_time,
            "split={split}: a first frame later than {FIRST_FRAME_MS} ms in each of {ATTEMPTS} attempts"
        );
    }
}

/// The time of the first frame in the log of a "startup" run.
fn first_frame_ms(log: &str) -> u64 {
    let (_, rest) = log
        .split_once("first session frame after ")
        .expect("the driver tells the time of the first frame");
    let (number, _) = rest.split_once(" ms").expect("milliseconds");
    number.parse().expect("a number")
}

/// The trusted project's server never answers: its start is waited for, and the screen says so.
#[test]
fn a_slow_mcp_server_is_named_while_the_start_waits_for_it() {
    let server = MockServer::start();
    let tmp = tempfile::tempdir().expect("temporary ConPTY test root");
    let settings = tmp.path().join("project").join(".workmate");
    fs::create_dir_all(&settings).expect("project settings directory");
    let silent = "[mcp_servers.silent]\ncommand = \"ping\"\nargs = [\"-n\", \"30\", \"127.0.0.1\"]\n\
                  startup_timeout_sec = 2\n";
    fs::write(settings.join("settings_naparnik.toml"), silent).expect("project settings");
    let run = json!({"startup": true, "question": true, "notice": "MCP: silent"});
    let log = passes(tmp.path(), &server.url(), &Notify::new(), &run);
    // The same measure sees this wait of 2 s, so it would see one in the test above.
    assert!(first_frame_ms(&log) > FIRST_FRAME_MS, "{log}");
}

/// The title of the window while no turn runs.
const TITLE: &str = "project - Напарник (готово)";

/// An editor started with Ctrl+G finds the console as one started by the shell does: modes, standard
/// handles, nothing in the input, its keys and the terminal's answers. Then the text and the title are back.
#[test]
fn the_editor_gets_the_console_as_the_shell_gives_it() {
    let server = MockServer::start();
    let tmp = tempfile::tempdir().expect("temporary ConPTY test root");
    let editor = tmp.path().join("probe.exe");
    let run = json!({
        "probe": true, "editor": editor, "arguments": "", "alone": ["shell"], "title": TITLE
    });
    passes(tmp.path(), &server.url(), &Notify::new(), &run);
}

/// The same with the vim that comes with Git: an MSYS program, it hung before the fix.
#[test]
fn vim_of_git_edits_the_text_and_gives_it_back() {
    let vim = Path::new(r"C:\Program Files\Git\usr\bin\vim.exe");
    if !vim.is_file() {
        let _ = writeln!(io::stdout(), "SKIPPED: no {} here", vim.display());
        return;
    }
    let server = MockServer::start();
    let tmp = tempfile::tempdir().expect("temporary ConPTY test root");
    let run = json!({
        "editor": vim, "arguments": "-u NONE -i NONE -n", "title": TITLE,
        "alone": ["plain", "byte", "releases", "releases-of-zero", "focus"]
    });
    passes(tmp.path(), &server.url(), &Notify::new(), &run);
}

/// One run of the driver in a directory of its own below `root` passes; its log.
fn passes(root: &Path, url: &str, gate: &Notify, scenario: &Value) -> String {
    let work = tempfile::tempdir_in(root).expect("directory of one run");
    let output = drive(root, work.path(), url, gate, scenario);
    let log = fs::read(work.path().join("driver.log")).unwrap_or_default();
    let diagnostics = String::from_utf8_lossy(&log);
    let _ = writeln!(io::stdout(), "{diagnostics}");
    assert!(!diagnostics.contains(KEY), "fake key displayed");
    assert!(
        output.as_ref().is_ok_and(ExitStatus::success),
        "ConPTY driver did not pass ({output:?}): {diagnostics}"
    );
    diagnostics.into_owned()
}

fn expect_budget(server: &MockServer) {
    let budget = json!({"limits": {
        "sliding_5h": {"used_percent": 0, "resets_at": null},
        "weekly": {"used_percent": 0, "resets_at": null}
    }});
    server.expect_any_order(
        Expectation::get("/public/v1/budget").respond(MockResponse::json(200, &budget)),
    );
}

fn expect_conversation(server: &MockServer) {
    server.expect_request(Expectation::post("/public/v1/conversations").respond(
        MockResponse::json(
            200,
            &json!({"uuid": CONV, "create_time": "2026-12-01T12:00:00Z"}),
        ),
    ));
}

fn expect_stream(server: &MockServer, gate: Arc<Notify>) {
    expect_budget(server);
    expect_conversation(server);
    let prefix = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .text("a1", PARAGRAPH)
        .into_bytes();
    let done = "\n\nsmoke-complete";
    let suffix = SseBuilder::new()
        .assistant_final(
            "a1",
            "u1",
            &format!("{PARAGRAPH}{done}"),
            &[],
            "stop",
            Some(done),
        )
        .into_bytes();
    server.expect_request(
        Expectation::post(&format!("/public/v1/conversations/{CONV}/messages"))
            .json_body_contains(json!({"role": "user", "parent_uuid": null}))
            .respond(MockResponse::sse_paused(prefix, gate, suffix)),
    );
}

fn drive(
    root: &Path,
    work: &Path,
    url: &str,
    gate: &Notify,
    scenario: &Value,
) -> io::Result<ExitStatus> {
    let project = root.join("project");
    let home = root.join("home");
    fs::create_dir_all(project.join(".git"))?;
    fs::create_dir_all(&home)?;
    let config_path = work.join("driver.json");
    let mut config = json!({
        "binary": env!("CARGO_BIN_EXE_naparnik"),
        "project": project,
        "paragraph": PARAGRAPH,
    });
    for (key, value) in scenario.as_object().into_iter().flatten() {
        config[key] = value.clone();
    }
    fs::write(&config_path, config.to_string())?;
    let native_root = std::env::var_os("SystemRoot")
        .ok_or_else(|| io::Error::other("Windows SystemRoot is not set"))?;
    let powershell =
        Path::new(&native_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/conpty/conpty-smoke.ps1");
    let log = File::create(work.join("driver.log"))?;
    let mut command = Command::new(powershell);
    // The variable keeps the proxy settings of this computer out.
    command.env_clear().env("HTTPS_PROXY", "");
    // A GitHub runner keeps PowerShell's list of module commands at the last one: without it every `echo`
    // of the user reads hundreds of modules, about 20 s.
    for key in [
        "SystemRoot",
        "WINDIR",
        "PATH",
        "ComSpec",
        "PATHEXT",
        "PSModuleAnalysisCachePath",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    let mut child = command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "RemoteSigned",
            "-File",
        ])
        .arg(script)
        .arg("-Config")
        .arg(config_path)
        .current_dir(work)
        .env("TEMP", work)
        .env("TMP", work)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("APPDATA", home.join("appdata"))
        .env("LOCALAPPDATA", home.join("localappdata"))
        .env("NAPARNIK_WORKMATE_HOME", &home)
        .env("NAPARNIK_CONFIG_DIR", root.join("config"))
        .env("NAPARNIK_DATA_DIR", root.join("data"))
        .env("NAPARNIK_BASE_URL", url)
        .env("NAPARNIK_API_KEY", KEY)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    // The typing scenario waits for twenty slow answers, including Windows timer rounding.
    let timeout = if scenario.get("typing").is_some() {
        240
    } else {
        80
    };
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let release = work.join("release-stream");
    let mut released = false;
    let result = loop {
        match child.try_wait() {
            Ok(Some(exit)) => break Ok(exit),
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(error);
            }
        }
        if !released && release.exists() {
            gate.notify_one();
            released = true;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "CONPTY_TIMEOUT: PowerShell driver did not terminate",
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if let Err(error) = &result {
        let _ = writeln!(io::stderr(), "{error}");
    }
    result
}
