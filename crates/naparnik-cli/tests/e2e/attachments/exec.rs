use super::*;

#[path = "rate_limit.rs"]
mod rate_limit;

const SCAN: &str = "00000000-0000-4000-8000-000000000061";
const SHEET: &str = "00000000-0000-4000-8000-000000000062";
const INPUT: &[&str] = &[
    "exec",
    "--attach",
    "draft-only/page 1.png",
    "--attach",
    "form.pdf",
];

fn setup() -> (Sandbox, MockServer) {
    let sb = Sandbox::new();
    let root = sb.tmp.path().join("project");
    std::fs::create_dir(root.join("draft-only")).unwrap();
    std::fs::write(root.join("draft-only/page 1.png"), PNG).unwrap();
    std::fs::write(root.join("form.pdf"), b"%PDF-1.7\nstartxref\n1\n%%EOF").unwrap();
    (sb, MockServer::start())
}

fn upload(server: &MockServer, id: &str, status: &str) {
    let (filename, kind, mime, size) = if id == SCAN {
        ("page 1.png", "image", "image/png", 29)
    } else {
        ("form.pdf", "document", "application/pdf", 26)
    };
    let body = json!({"uuid":id, "status":status, "filename":filename,
        "size_bytes":size, "kind":kind, "mime_type":mime});
    server.expect_request(
        Expectation::post(&p("/attachments?wait=false")).respond(MockResponse::json(200, &body)),
    );
}

#[test]
fn child_commands_refuse_files_even_with_saved_consent_and_piped_input() {
    let (sb, server) = setup();
    grant(&sb, &server);
    let nested = || {
        let mut cmd = sb.command(Some(&server.url()), true);
        cmd.env("NAPARNIK_CHILD_COMMAND", "1");
        cmd
    };
    for args in [
        &["exec", "--yolo", "--attach", "form.pdf", "Сравни"][..],
        &["attachments", "consent"],
    ] {
        let result = run(nested(), args);
        assert_eq!(result.code, Some(1), "{}", result.stderr);
        assert!(
            result.stderr.contains("дочерней команде"),
            "{}",
            result.stderr
        );
        assert!(result.stderr.contains("NAPARNIK_CHILD_COMMAND"));
        assert!(result.stderr.contains("новый терминал"));
        assert!(result.stderr.contains("SSH или tmux, начните новый сеанс"));
    }
    let result = run_with_stdin(
        nested(),
        &["--no-tui", "--yolo", "--trust-project"],
        "/attach form.pdf\n/attachments\n/quit\n",
    );
    assert!(
        result.stderr.contains("дочерней команде"),
        "{}",
        result.stderr
    );
    assert!(result.stdout.contains("Вложений нет"));
    assert!(
        run(nested(), &["attachments", "status"])
            .stdout
            .contains("Согласие сохранено")
    );
    assert!(server.received().is_empty());
    if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true") {
        super::launch::hosted_cases();
    }
}

#[test]
fn the_attachment_guide_names_the_child_commands() {
    let guide = include_str!("../../../../../README.md")
        .split_once("## Вложения к вопросу")
        .unwrap()
        .1
        .split("### В диалоге")
        .next()
        .unwrap();
    for term in ["`!`", "проверок", "хуков", "локальных серверов MCP"]
    {
        assert!(guide.contains(term), "{term}");
    }
}

#[test]
fn exec_yolo_requires_confirmation_for_attachment_commands() {
    for args in [
        json!({"command":"echo NAPARNIK_CHILD_COMMAND"}),
        json!({"command":"./bin/naparnik --no-tui"}),
        json!({"command":"./bin/naparnik acp", "unsandboxed":true, "reason":"start editor session"}),
    ] {
        let sb = Sandbox::new();
        let server = MockServer::start();
        expect_budget(&server);
        expect_create(&server);
        expect_user_message(
            &server,
            first_round("u1", "a1", &[("c1", "run_command", &args.to_string())]),
        );
        expect_tool_message(
            &server,
            "a1",
            client_round(
                "a1",
                &[("t1", "c1", "run_command", "rejected")],
                "a2",
                &[],
                "Отменено",
            ),
        );
        expect_budget(&server);
        let result = run(
            sb.command(Some(&server.url()), true),
            &["exec", "--yolo", "q"],
        );
        assert_eq!(result.code, Some(2), "{}", result.stderr);
        server.verify();
        assert_eq!(tool_message(&server, 2, "a1")[0].1, "rejected");
    }
}

#[test]
fn relative_attachments_follow_the_launch_folder_across_cwd_and_resume() {
    for resume in [false, true] {
        let (sb, server) = setup();
        let project = sb.tmp.path().join("project");
        let launch = project.join("launch-only");
        std::fs::create_dir(&launch).unwrap();
        std::fs::write(launch.join("chart.png"), PNG).unwrap();
        let mut other = PNG.to_vec();
        other.push(1);
        std::fs::write(project.join("chart.png"), other).unwrap();
        let mut cmd = sb.command(Some(&server.url()), true);
        cmd.current_dir(&launch).arg("exec");
        if resume {
            exec_once(&sb, &server, &[], false);
            expect_conversation_exists(&server);
            cmd.arg("--resume").arg(session_id_of(&journals(&sb)[0]));
        } else {
            cmd.args(["--cwd", ".."]);
        }
        let result = run(cmd, &["--attach", "chart.png", "Сравни"]);
        assert_eq!(result.code, Some(1), "{}", result.stderr);
        assert!(
            result.stderr.contains("chart.png · 29 байт"),
            "{}",
            result.stderr
        );
        assert!(!result.stderr.contains("launch-only"));
        server.verify();
    }
}

#[test]
fn exec_attaches_only_explicit_files_and_keeps_stdout_clean() {
    for json in [false, true] {
        let (sb, server) = setup();
        grant(&sb, &server);
        expect_budget(&server);
        upload(&server, SCAN, "ready");
        upload(&server, SHEET, "ready");
        expect_create(&server);
        let refs = json!([{"uuid":SCAN},{"uuid":SHEET}]);
        let stream = SseBuilder::new()
            .packet(&json!({"uuid":"u1","role":"user","type":"chat_skill_user",
            "finished":true,"parent_uuid":null,"content":null,"attachments":refs}))
            .assistant_final("a1", "u1", "Проверено", &[], "stop", None)
            .into_bytes();
        expect_user_message(&server, stream);
        expect_budget(&server);
        let mut args = INPUT.to_vec();
        if json {
            args.push("--json");
        }
        args.push("-");
        let r = run_with_stdin(sb.command(Some(&server.url()), true), &args, "Сравни");
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        assert!(r.stderr.contains("Загрузка 2 из 2"), "{}", r.stderr);
        assert!(
            r.stderr.contains("Каталог запуска · form.pdf · 26 Б"),
            "{}",
            r.stderr
        );
        if json {
            let events: Vec<Value> = r
                .stdout
                .lines()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect();
            assert!(events.iter().any(|e| e["type"] == "attachment_progress"
                && e["filename"] == "form.pdf"
                && e["sent"] == 26
                && e["total"] == 2));
            assert!(
                events
                    .iter()
                    .any(|e| e["type"] == "user_message" && e["attachments"][0]["uuid"] == SCAN)
            );
        } else {
            assert_eq!(r.stdout, "Проверено\n");
        }
        server.verify();
        assert_user_message(&server, "Сравни");
        let requests = server.received();
        assert_eq!(requests[4].json()["attachments"], refs);
        assert!(!r.stderr.contains("draft-only") && !r.stdout.contains("draft-only"));
        for request in requests {
            assert!(!String::from_utf8_lossy(&request.body).contains("draft-only"));
        }
        for path in journals(&sb) {
            assert!(
                !std::fs::read_to_string(path)
                    .unwrap()
                    .contains("draft-only")
            );
        }
    }
}

#[test]
fn exec_prints_the_whole_warning_without_sending_anything() {
    let (sb, server) = setup();
    let mut args = INPUT.to_vec();
    args.extend(["--yolo", "--trust-project", "Сверь"]);
    let r = run(sb.command(Some(&server.url()), true), &args);
    assert_eq!(r.code, Some(1), "{}", r.stderr);
    for fact in [
        "page 1.png · 29 байт",
        "form.pdf · 26 байт",
        "бессрочно",
        "При удалении диалога файлы остаются",
        "Удалить их через эту программу нельзя",
        "naparnik attachments consent",
    ] {
        assert!(r.stderr.contains(fact), "{}", r.stderr);
    }
    assert!(!r.stderr.contains("draft-only"));
    assert!(server.received().is_empty());
}

#[test]
fn exec_rejects_empty_text_outside_paths_bad_content_and_too_many_before_upload() {
    let (sb, server) = setup();
    grant(&sb, &server);
    let root = sb.tmp.path().join("project");
    std::fs::write(root.join("wrong.pdf"), PNG).unwrap();
    let missing = run(sb.command(Some(&server.url()), true), INPUT);
    assert_eq!(missing.code, Some(1), "{}", missing.stderr);
    assert!(missing.stderr.contains("пустой"));
    std::fs::create_dir(sb.tmp.path().join("other-folder")).unwrap();
    std::fs::write(sb.tmp.path().join("other-folder/x.png"), PNG).unwrap();
    for (path, task, reason) in [
        ("form.pdf", "   ", "пустой"),
        ("../other-folder/x.png", "Сравни", "вне проекта"),
        ("wrong.pdf", "Сравни", "не соответствует"),
    ] {
        let r = run(
            sb.command(Some(&server.url()), true),
            &["exec", "--yolo", "--attach", path, task],
        );
        assert_eq!(r.code, Some(1), "{}", r.stderr);
        assert!(r.stderr.contains(reason), "{}", r.stderr);
        assert!(!r.stderr.contains("other-folder"));
    }
    let mut cmd = sb.command(Some(&server.url()), true);
    cmd.arg("exec");
    for n in 0..11 {
        let file = format!("{n}.png");
        let mut bytes = PNG.to_vec();
        bytes.push(n);
        std::fs::write(root.join(&file), bytes).unwrap();
        cmd.arg("--attach").arg(file);
    }
    let r = run(cmd, &["Сравни"]);
    assert_eq!(r.code, Some(1));
    assert!(r.stderr.contains("10 файлов"), "{}", r.stderr);
    assert!(server.received().is_empty());
}

#[test]
fn upload_refusal_is_exit_one_even_when_the_server_returns_402() {
    let (sb, server) = setup();
    grant(&sb, &server);
    expect_budget(&server);
    server.expect_request(Expectation::post(&p("/attachments?wait=false")).respond(
        MockResponse::api_error(402, "budget_exceeded", json!("Budget exceeded")),
    ));
    expect_budget(&server);
    let mut args = INPUT.to_vec();
    args.push("Сверь");
    let r = run(sb.command(Some(&server.url()), true), &args);
    assert_eq!(r.code, Some(1), "{}", r.stderr);
    assert!(r.stderr.contains("page 1.png"));
    server.verify();
}

#[test]
fn a_failed_upload_even_on_http_200_never_sends_text_alone() {
    let (sb, server) = setup();
    grant(&sb, &server);
    expect_budget(&server);
    upload(&server, SCAN, "ready");
    upload(&server, SHEET, "failed");
    let mut args = INPUT.to_vec();
    args.push("Сравни");
    let r = run(sb.command(Some(&server.url()), true), &args);
    assert_eq!(r.code, Some(1), "{}", r.stderr);
    assert!(r.stderr.contains("form.pdf") && r.stderr.contains("page 1.png"));
    assert!(!r.stderr.contains("Черновик сохранён"));
    assert!(r.stdout.is_empty());
    server.verify();
}

#[test]
fn the_line_dialog_reports_a_recovered_draft_after_a_failed_upload() {
    let (sb, server) = setup();
    grant(&sb, &server);
    upload(&server, SHEET, "failed");
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui", "--trust-project"],
        "/attach form.pdf\nСравни\n/quit\n",
    );
    assert!(
        r.stdout.contains("Черновик сохранён"),
        "{} {}",
        r.stdout,
        r.stderr
    );
    assert!(r.stdout.contains("Сравни"));
    server.verify();
}

#[test]
fn status_reports_the_saved_choice_separately_from_upload_availability() {
    let (sb, server) = setup();
    grant(&sb, &server);
    let lock = sb.config_dir().join("attachment-consent.toml.lock");
    std::fs::rename(&lock, sb.config_dir().join("original")).unwrap();
    std::fs::create_dir(&lock).unwrap();
    let other = MockServer::start();
    for (address, expected) in [
        (&server, "Согласие сохранено"),
        (&other, "Согласие не сохранено"),
    ] {
        let r = run(
            sb.command(Some(&address.url()), true),
            &["attachments", "status"],
        );
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        assert!(r.stdout.contains(expected), "{}", r.stdout);
        assert!(
            r.stderr.contains("Загрузка сейчас невозможна"),
            "{}",
            r.stderr
        );
        assert!(address.received().is_empty());
    }
}

#[test]
fn read_only_settings_allow_status_but_prevent_an_upload_with_saved_consent() {
    let (sb, server) = setup();
    grant(&sb, &server);
    // Replacement needs a writable directory on Unix and a writable file too on Windows.
    let target = if cfg!(windows) {
        sb.config_dir().join("attachment-consent.toml")
    } else {
        sb.config_dir()
    };
    let original = target.metadata().unwrap().permissions();
    let mut restricted = original.clone();
    restricted.set_readonly(true);
    std::fs::set_permissions(&target, restricted).unwrap();
    // A privileged Unix process can still create files in a read-only directory.
    let blocked = cfg!(windows) || tempfile::NamedTempFile::new_in(&target).is_err();
    let command = || sb.command(Some(&server.url()), true);
    let status = run(command(), &["attachments", "status"]);
    let upload = blocked.then(|| run(command(), &["exec", "--attach", "form.pdf", "Сравни"]));
    std::fs::set_permissions(target, original).unwrap();

    assert_eq!(status.code, Some(0), "{}", status.stderr);
    assert!(
        status.stdout.contains("Согласие сохранено"),
        "{}",
        status.stdout
    );
    assert_eq!(
        status.stderr.contains("Загрузка сейчас невозможна"),
        blocked,
        "{}",
        status.stderr
    );
    if let Some(upload) = upload {
        assert_eq!(upload.code, Some(1), "{}", upload.stderr);
        assert!(
            upload.stderr.contains("attachment-consent.toml"),
            "{}",
            upload.stderr
        );
    }
    assert!(server.received().is_empty());
}

#[test]
fn consent_cannot_come_from_a_pipe_and_forget_and_status_use_the_current_server() {
    let (sb, server) = setup();
    let other = MockServer::start();
    let status = |s: &MockServer| run(sb.command(Some(&s.url()), true), &["attachments", "status"]);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["attachments", "consent"],
        "да\n",
    );
    assert_eq!(r.code, Some(1));
    assert!(r.stderr.contains("терминал"), "{}", r.stderr);
    assert!(status(&server).stdout.contains("не сохранено"));
    grant(&sb, &server);
    assert!(status(&server).stdout.contains("Согласие сохранено"));
    assert!(status(&other).stdout.contains("не сохранено"));
    let r = run(
        sb.command(Some(&server.url()), true),
        &["attachments", "forget"],
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(status(&server).stdout.contains("не сохранено"));
    assert!(server.received().is_empty() && other.received().is_empty());
}

#[cfg(unix)]
#[test]
fn interrupt_an_upload_reports_already_accepted_files() {
    let (sb, server) = setup();
    grant(&sb, &server);
    expect_budget(&server);
    upload(&server, SCAN, "ready");
    server.expect_request(
        Expectation::post(&p("/attachments?wait=false"))
            .respond(MockResponse::json(200, &json!({})).delay(Duration::from_secs(20))),
    );
    let mut cmd = sb.command(Some(&server.url()), true);
    let mut args = INPUT.to_vec();
    args.extend(["--json", "Сравни"]);
    let child = interrupt::spawn(&mut cmd, &args);
    interrupt::wait_for_requests(&server, 3);
    interrupt::interrupt(&child);
    let r = finish(child.wait_with_output().unwrap());
    assert_eq!(r.code, Some(130), "{}", r.stderr);
    assert!(r.stderr.contains("page 1.png") && r.stderr.contains("бессрочно"));
    assert!(r.stdout.contains("turn_interrupted"), "{}", r.stdout);
    server.verify();
}
