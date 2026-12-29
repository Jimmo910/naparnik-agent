#[path = "attachments/exec.rs"]
mod exec;
#[path = "attachments/launch.rs"]
mod launch;

use super::*;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03\x08\x02\0\0\0";

#[test]
fn line_dialog_keeps_files_and_never_grants_consent_from_a_pipe() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let project = sb.tmp.path().join("project");
    let dir = project.join("private-folder");
    std::fs::create_dir(&dir).unwrap();

    std::fs::write(dir.join("scan 1.png"), PNG).unwrap();
    let run = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui", "--yolo", "--trust-project"],
        "/help\n/attach \"private-folder/scan 1.png\"\n\n/attachments\nВопрос\ny\n/detach 1\n/attachments forget\n/quit\n",
    );
    let both = format!("{}\n{}", run.stdout, run.stderr);
    assert_eq!(run.code, Some(0), "{both}");
    assert!(
        both.contains("/attach") && both.contains("--clipboard"),
        "{both}"
    );
    assert!(
        both.matches("[1. scan 1.png · 29 Б]").count() >= 2,
        "{both}"
    );
    assert!(!both.contains("private-folder"), "{both}");
    assert!(both.contains("Добавьте вопрос"), "{both}");
    assert!(both.contains("бессрочно"), "{both}");
    assert!(both.contains("Черновик сохранён в этом диалоге."), "{both}");
    assert!(both.contains("Вложений нет"), "{both}");
    assert!(server.received().is_empty());
}

fn grant(sb: &Sandbox, server: &MockServer) {
    use naparnik_api::{ApiKey, ClientBuilder};
    use naparnik_core::config::Dirs;
    use naparnik_core::config::attachment_consent::{Choice, Consent};
    use naparnik_core::permissions::attachments::CheckedAttachment;

    let key = ApiKey::parse(FAKE_KEY).unwrap();
    let client = ClientBuilder::new(key.clone())
        .base_url(server.url())
        .build()
        .unwrap();
    let dirs = Dirs {
        config: sb.config_dir(),
        data: sb.tmp.path().join("data"),
    };
    let file = CheckedAttachment::picture("scan.png", PNG.to_vec()).unwrap();
    Consent::new(&dirs, &client, &key)
        .unwrap()
        .question(&[std::sync::Arc::new(file)])
        .unwrap()
        .answer(Choice::Allow)
        .unwrap();
}

#[test]
fn piped_messages_that_end_in_file_names_reach_the_model_verbatim() {
    for message in [
        "~/in.csv сделай out.xlsx",
        r"C:\data\in.csv преобразуй в out.xlsx",
        "~/scan.png",
    ] {
        let sb = Sandbox::new();
        let server = MockServer::start();
        expect_create(&server);
        expect_user_message(&server, SseBuilder::answer("u1", "a1", "ok").into_bytes());
        expect_budget(&server);
        let run = run_with_stdin(
            sb.command(Some(&server.url()), true),
            &["--no-tui", "--trust-project"],
            &format!("{message}\n/quit\n"),
        );
        assert_eq!(run.code, Some(0), "{}", run.stderr);
        server.verify();
        // The engine appends its usual language note to the English path.
        let expected = if message.is_ascii() {
            format!("{message}\n\n(Reply in English.)")
        } else {
            message.to_owned()
        };
        assert_user_message(&server, &expected);
    }
}

#[test]
fn a_command_with_a_path_cannot_send_a_draft_with_saved_consent() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    grant(&sb, &server);
    std::fs::write(sb.tmp.path().join("project/scan.png"), PNG).unwrap();
    let run = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui", "--trust-project"],
        "/attach scan.png\n/my-command docs/spec.pdf\n/attachments\n/quit\n",
    );
    let both = format!("{}\n{}", run.stdout, run.stderr);
    assert_eq!(run.code, Some(0), "{both}");
    assert!(both.contains("/my-command"), "{both}");
    assert!(both.matches("[1. scan.png").count() >= 2, "{both}");
    assert!(server.received().is_empty());
}

#[test]
fn the_line_dialog_sends_only_a_checked_file_and_lists_it_after_delivery() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    grant(&sb, &server);
    let dir = sb.tmp.path().join("project").join("local-only");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("scan.png"), PNG).unwrap();
    let id = "00000000-0000-4000-8000-000000000031";
    server.expect_request(Expectation::post(&p("/attachments?wait=false")).respond(
        MockResponse::json(
            200,
            &json!({"uuid":id,"status":"ready","filename":"scan.png",
            "size_bytes":29,"kind":"image","mime_type":"image/png"}),
        ),
    ));
    expect_create(&server);
    let stream = SseBuilder::new()
        .packet(&json!({"uuid":"u1","role":"user","type":"chat_skill_user",
        "finished":true,"parent_uuid":null,"content":null,"attachments":[{"uuid":id}]}))
        .assistant_final("a1", "u1", "Готово", &[], "stop", None)
        .into_bytes();
    expect_user_message(&server, stream);
    expect_budget(&server);
    let run = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui", "--trust-project"],
        "/attach\nlocal-only/scan.png\nСравни\n/attachments\n/quit\n",
    );
    let both = format!("{}\n{}", run.stdout, run.stderr);
    assert_eq!(run.code, Some(0), "{both}");
    assert!(both.contains(id) && both.contains("Готово"), "{both}");
    assert!(!both.contains("local-only"), "{both}");
    server.verify();
    let requests = server.received();
    assert!(
        requests
            .iter()
            .all(|r| !String::from_utf8_lossy(&r.body).contains("local-only"))
    );
    let message: Value = serde_json::from_slice(&requests[2].body).unwrap();
    assert_eq!(message["attachments"], json!([{"uuid": id}]));
    for path in journals(&sb) {
        assert!(
            !std::fs::read_to_string(path)
                .unwrap()
                .contains("local-only")
        );
    }
}
