//! `exec --worktree`: the real binary with real git against the scripted server.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use naparnik_core::config::{ProjectPin, project_config_file, save_trust};
use naparnik_core::session::{JournalWriter, SessionMeta};
use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder, leave_copy};
use serde_json::json;

const CONV: &str = "00000000-0000-4000-8000-000000000001";
const SETTINGS: &str = "[permissions]\nallow = [\"write_file\"]\n";

struct Place {
    tmp: tempfile::TempDir,
    server: MockServer,
}

fn git(root: &Path, args: &[&str]) -> String {
    let nothing = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", nothing)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {error}");
    String::from_utf8(out.stdout).unwrap()
}

impl Place {
    /// A repository whose settings let `write_file` work once it is trusted.
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let place = Self {
            tmp,
            server: MockServer::start(),
        };
        let project = place.project();
        let settings = project_config_file(&project);
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::create_dir(place.tmp.path().join("home")).unwrap();
        std::fs::write(settings, SETTINGS).unwrap();
        git(&project, &["init", "-q"]);
        git(&project, &["config", "core.autocrlf", "false"]);
        git(&project, &["add", "."]);
        git(&project, &["commit", "-qm", "first"]);
        place
    }

    fn project(&self) -> PathBuf {
        self.tmp.path().join("project")
    }

    /// Settings and data in one directory, as on macOS and Windows by default.
    fn own(&self) -> PathBuf {
        self.tmp.path().join("own")
    }

    fn copy(&self, name: &str) -> PathBuf {
        let mut copies = std::fs::read_dir(self.own().join("worktrees")).unwrap();
        copies.next().unwrap().unwrap().path().join(name)
    }

    fn exec(&self, args: &[&str]) -> Output {
        self.run(&[&["exec"][..], args].concat())
    }

    /// The user's settings open the directory `writable` to commands, or none.
    fn open_to_commands(&self, writable: Option<&Path>) {
        let path = writable.map(|dir| format!("'{}'", dir.display()));
        let path = path.unwrap_or_default();
        let settings = format!("[sandbox]\nmode = \"off\"\nwritable = [{path}]\n");
        std::fs::create_dir_all(self.own()).unwrap();
        std::fs::write(self.own().join("config.toml"), settings).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        let home = self.tmp.path().join("home");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_naparnik"));
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("NAPARNIK_") {
                cmd.env_remove(&name);
            }
        }
        cmd.current_dir(self.project())
            .env("NAPARNIK_CONFIG_DIR", self.own())
            .env("NAPARNIK_DATA_DIR", self.own())
            .env("NAPARNIK_WORKMATE_HOME", &home)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("NAPARNIK_BASE_URL", self.server.url())
            .env("NAPARNIK_API_KEY", "fake-key-worktree")
            // Keeps the proxy settings of this computer out.
            .env("HTTPS_PROXY", "")
            .stdin(Stdio::null())
            .args(args)
            .output()
            .unwrap()
    }

    fn expect_start(&self) {
        self.expect_budget();
        let created = json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"});
        self.server.expect_request(
            Expectation::post("/public/v1/conversations")
                .respond(MockResponse::json(200, &created)),
        );
    }

    fn expect_message(&self, role: &str, answer: SseBuilder) {
        let path = format!("/public/v1/conversations/{CONV}/messages");
        self.server.expect_request(
            Expectation::post(&path)
                .json_body_contains(json!({"role": role}))
                .respond(MockResponse::sse(answer.into_bytes())),
        );
    }

    fn expect_answer(&self) {
        self.expect_start();
        self.expect_message("user", SseBuilder::answer("u1", "a1", "Готово"));
        self.expect_budget();
    }

    fn expect_budget(&self) {
        let limit = json!({"used_percent": 1.0, "resets_at": null});
        let budget = json!({"limits": {"sliding_5h": limit, "weekly": limit}});
        self.server.expect_request(
            Expectation::get("/public/v1/budget").respond(MockResponse::json(200, &budget)),
        );
    }

    /// The model writes `new.txt` with the outcome `status`.
    fn expect_write(&self, status: &str) {
        self.expect_start();
        let call = (
            "c1",
            "write_file",
            r#"{"path": "new.txt", "content": "x\n"}"#,
        );
        let calls = SseBuilder::new()
            .user_echo("u1", None)
            .assistant_start("a1", "u1")
            .assistant_final("a1", "u1", "", &[call], "tool_calls", None);
        self.expect_message("user", calls);
        let answer = SseBuilder::new()
            .tool_message("t1", "a1", "c1", "write_file", status, Some("..."))
            .assistant_start("a2", "t1")
            .text("a2", "Готово")
            .assistant_final("a2", "t1", "Готово", &[], "stop", None);
        self.expect_message("tool", answer);
        self.expect_budget();
    }
}

fn stderr(output: &Output, code: i32) -> String {
    let text = String::from_utf8(output.stderr.clone()).unwrap();
    assert_eq!(output.status.code(), Some(code), "{text}");
    text
}

/// The trust in the original holds for its copy; the work stays there and goes on under the name.
#[test]
fn a_trusted_project_is_worked_on_in_its_copy() {
    let place = Place::new();
    let project = place.project();
    let user = place.own().join("config.toml");
    std::fs::create_dir(place.own()).unwrap();
    save_trust(&user, &project, &ProjectPin::of(SETTINGS), true).unwrap();
    std::fs::write(project.join("mine.txt"), "x").unwrap();

    place.expect_write("ok");
    let first = stderr(&place.exec(&["--worktree", "fix", "Напиши"]), 0);
    assert!(first.contains("Создаю рабочую копию"), "{first}");
    assert!(first.contains("не попадут, файлов: 1"), "{first}");
    assert!(first.contains("изменено файлов: 1, коммитов: 0"), "{first}");
    assert!(place.copy("fix").join("new.txt").is_file());
    assert!(!project.join("new.txt").exists());

    place.expect_answer();
    let second = stderr(&place.exec(&["Привет", "--worktree=fix"]), 0);
    assert!(second.contains("Продолжаю в рабочей копии"), "{second}");
    assert!(place.copy("fix").join("new.txt").is_file());
    place.server.verify();
}

#[test]
fn a_restart_names_the_kept_branch_and_the_commit_it_checked_out() {
    let place = Place::new();
    let project = place.project();
    let args = ["--worktree", "fix", "Привет"];
    place.expect_answer();
    let first = stderr(&place.exec(&args), 0);
    assert!(!first.contains("сохранённой ветке"), "{first}");

    let root = place.copy("fix");
    let start = git(&project, &["rev-parse", "HEAD"]);
    let start = start.trim();
    std::fs::write(root.with_file_name(".fix.making"), start).unwrap();
    let branch = "naparnik/fix";
    let path = root.to_str().unwrap();
    git(&project, &["worktree", "add", "-q", "-b", branch, path]);
    git(&project, &["commit", "--amend", "-qm", "rewritten"]);
    assert_ne!(git(&project, &["rev-parse", "HEAD"]).trim(), start);

    place.expect_answer();
    let second = stderr(&place.exec(&args), 0);
    let notice = format!("на сохранённой ветке {branch}, коммит {start}");
    assert_eq!(second.matches(&notice).count(), 1, "{second}");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]).trim(), start);
    place.server.verify();
}

#[test]
fn an_untrusted_project_is_not_trusted_in_its_copy_and_no_work_leaves_no_copy() {
    let place = Place::new();
    place.expect_write("rejected");
    let text = stderr(&place.exec(&["--worktree", "fix", "Напиши"]), 2);
    assert!(text.contains("ветка naparnik/fix удалены"), "{text}");
    assert!(!place.copy("fix").exists());
    let branches = git(&place.project(), &["branch", "--list", "naparnik/*"]);
    assert_eq!(branches, "");
    place.server.verify();
}

#[test]
fn a_relative_attachment_never_selects_the_committed_version_in_the_copy() {
    let place = Place::new();
    let project = place.project();
    let path = project.join("form.pdf");
    std::fs::write(&path, b"%PDF-1.7\nstartxref\n1\n%%EOF").unwrap();
    git(&project, &["add", "form.pdf"]);
    git(&project, &["commit", "-qm", "form"]);
    std::fs::write(&path, b"%PDF-1.7\nupdated\nstartxref\n1\n%%EOF").unwrap();
    let result = place.exec(&["--worktree", "fix", "--attach", "form.pdf", "Сверь"]);
    let error = stderr(&result, 1);
    assert!(error.contains("form.pdf"), "{error}");
    assert!(!error.contains("naparnik attachments consent"), "{error}");
    assert!(place.server.received().is_empty());
}

/// Standard input is empty here: the refusal comes before anything is made for the copy.
#[test]
fn the_prompt_from_stdin_is_read_before_the_copy_is_made() {
    let place = Place::new();
    stderr(&place.exec(&["--worktree", "fix", "-"]), 1);
    assert!(!place.own().join("worktrees").exists());
    let branches = git(&place.project(), &["branch", "--list", "naparnik/*"]);
    assert_eq!(branches, "");
    assert!(place.server.received().is_empty());
}

/// A directory with a file of git settings. The temporary directory would be open to commands anyway.
fn shared_settings() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let file = dir.path().join("shared.cfg");
    std::fs::write(&file, "[core]\n\tabbrev = 12\n").unwrap();
    (dir, file)
}

/// The next start without that directory removes the copy: the start before has not saved it.
#[test]
fn a_start_removes_a_left_copy_unless_its_settings_are_open_to_commands_now() {
    let place = Place::new();
    let (shared, file) = shared_settings();
    let session = "20260101T000000Z-aaaaaa";
    let copy = leave_copy(&place.project(), &place.own(), session, &file).unwrap();
    for stays in [true, false] {
        place.open_to_commands(stays.then_some(shared.path()));
        place.expect_answer();
        let text = stderr(&place.exec(&["Привет"]), 0);
        assert_eq!(copy.exists(), stays, "{text}");
    }
    place.server.verify();
}

#[test]
fn a_deleted_session_takes_its_copy_unless_the_settings_are_open_to_commands() {
    let (shared, file) = shared_settings();
    for stays in [true, false] {
        let place = Place::new();
        let (project, data) = (place.project(), place.own());
        let meta = SessionMeta::new(project.clone(), project.clone(), place.server.url());
        drop(JournalWriter::create(&data, &meta).unwrap());
        let id = meta.session_id.as_str();
        let copy = leave_copy(&project, &data, id, &file).unwrap();
        place.open_to_commands(stays.then_some(shared.path()));
        let text = stderr(&place.run(&["sessions", "delete", id, "--yes"]), 0);
        assert_eq!(copy.exists(), stays, "{text}");
    }
}

#[test]
fn without_a_repository_the_session_does_not_start() {
    let place = Place::new();
    let plain = place.tmp.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    let args = ["--cwd", plain.to_str().unwrap(), "--worktree", "fix", "q"];
    let text = stderr(&place.exec(&args), 1);
    assert!(text.contains("не в репозитории git"), "{text}");
    assert!(place.server.received().is_empty());
}
