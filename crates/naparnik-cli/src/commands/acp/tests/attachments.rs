use super::*;

const PICTURE: &str = "00000000-0000-4000-8000-000000000081";
const FORM: &str = "00000000-0000-4000-8000-000000000082";
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAADCAIAAAA=";
const PDF: &str = "JVBERi0xLjcKc3RhcnR4cmVmCjEKJSVFT0Y=";

fn picture() -> Value {
    json!({"type":"image", "mimeType":"image/png", "data":PNG})
}

fn form() -> Value {
    json!({"type":"resource","resource":{"uri":"file:///private-area/form%201.pdf",
        "mimeType":"application/pdf","blob":PDF}})
}

fn task() -> Value {
    json!({"type":"text","text":"Сравни"})
}

fn expect_picture(server: &MockServer, status: &str) {
    let answer = json!({"uuid":PICTURE,"filename":"image-1.png","kind":"image",
        "size_bytes":29,"mime_type":"image/png","status":status});
    server.expect_request(
        Expectation::post("/public/v1/attachments?wait=false")
            .respond(MockResponse::json(200, &answer)),
    );
}

async fn permission(client: &mut Client, needle: &str) -> Value {
    let request = client.reply().await;
    assert_eq!(request["method"], "session/request_permission", "{request}");
    assert_eq!(request["params"]["options"][0]["kind"], "reject_once");
    let body = request["params"]["toolCall"].to_string();
    assert!(body.contains(needle), "{body}");
    assert!(!body.contains(PNG) && !body.contains(PDF) && !body.contains("private-area"));
    request
}

#[tokio::test]
async fn image_and_blob_are_checked_together_and_sent_only_after_both_answers() {
    let place = Place::new();
    let server = MockServer::start();
    expect_picture(&server, "ready");
    let answer = json!({"uuid":FORM,"filename":"form 1.pdf","kind":"document",
        "size_bytes":26,"mime_type":"application/pdf","status":"ready"});
    server.expect_request(
        Expectation::post("/public/v1/attachments?wait=false")
            .respond(MockResponse::json(200, &answer)),
    );
    let refs = json!([{"uuid":PICTURE},{"uuid":FORM}]);
    let stream = SseBuilder::new()
        .packet(&json!({"uuid":"u1","role":"user","type":"chat_skill_user",
            "finished":true,"parent_uuid":null,"content":null,"attachments":refs}))
        .assistant_final("a1", "u1", "Проверено", &[], "stop", None)
        .into_bytes();
    expect_message(&server, MockResponse::sse(stream));
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.send(3, &session, &json!([task(), picture(), form()]));
        let outside = permission(&mut client, "вне проекта").await;
        assert!(outside.to_string().contains("form 1.pdf"));
        client.choose(&outside, "allow_once");
        let consent = permission(&mut client, "бессрочно").await;
        for part in [
            "image-1.png · 29 байт",
            "form 1.pdf · 26 байт",
            "файлы остаются на сервере",
            "Удалить их через эту программу нельзя",
        ] {
            assert!(consent.to_string().contains(part), "{consent}");
        }
        assert!(server.received().is_empty());
        client.choose(&consent, "allow_always");
        let reply = client.reply().await;
        assert_eq!(reply["result"]["stopReason"], "end_turn", "{reply}");
        assert!(client.shown().contains("Загрузка 2 из 2"));
        client.request(4, "session/close", &json!({"sessionId":session}));
        assert_eq!(client.reply().await["id"], 4);
        let raw = std::fs::read_to_string(place.journal(&session)).unwrap();
        for hidden in [PNG, PDF, "private-area"] {
            assert!(!raw.contains(hidden));
        }
        let journal = naparnik_core::session::read_journal(&place.journal(&session)).unwrap();
        let history = super::super::sessions::replay(&journal, &place.project(), 4096);
        let rendered = json!(history).to_string();
        for part in ["image-1.png", "29", "form 1.pdf", "26"] {
            assert!(rendered.contains(part), "{rendered}");
        }
    })
    .await;
    server.verify();
    let sent = server.received();
    assert_eq!(sent[3].json()["attachments"], refs);
    assert!(
        sent[3].json()["content"]
            .as_str()
            .unwrap()
            .ends_with("Сравни")
    );
    assert!(
        sent.iter()
            .all(|r| !String::from_utf8_lossy(&r.body).contains("private-area"))
    );
}

#[tokio::test]
async fn nested_editor_refuses_binary_input_before_any_permission() {
    let place = Place::new();
    let server = MockServer::start();
    let base = place.load(&server.url());
    let load: Load = Arc::new(move |cwd| {
        let mut ctx = base(cwd)?;
        ctx.child_command = true;
        ctx.config.settings.skip_all_confirmations = true;
        Ok(ctx)
    });
    connect(&place, load, async |mut client| {
        let session = client.started().await;
        client.send(3, &session, &json!([task(), picture(), form()]));
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
        assert!(client.shown().contains("дочерней команде"));
    })
    .await;
    assert!(server.received().is_empty());
}

#[tokio::test]
async fn rejection_and_cancel_leave_no_files_for_the_next_prompt() {
    let place = Place::new();
    let server = MockServer::start();
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.send(3, &session, &json!([task(), form()]));
        let request = permission(&mut client, "вне проекта").await;
        client.choose(&request, "reject_once");
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
        client.send(4, &session, &json!([task(), picture()]));
        let request = permission(&mut client, "бессрочно").await;
        client.cancel(&session);
        assert_eq!(client.reply().await["result"]["stopReason"], "cancelled");
        client.choose(&request, "allow_always");
        client.send(5, &session, &json!([picture(), task()]));
        let request = permission(&mut client, "бессрочно").await;
        client.choose(&request, "reject_once");
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
        assert!(
            client.shown().contains("не отправлен"),
            "{}",
            client.shown()
        );
        client.send(
            6,
            &session,
            &json!([{"type":"text","text":"/status"},picture()]),
        );
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
        assert!(client.shown().contains(text::NO_ATTACHMENTS));
    })
    .await;
    assert!(server.received().is_empty());
}

#[tokio::test]
async fn pictures_use_the_transmitted_format_and_optional_fields_accept_null() {
    let place = Place::new();
    let server = MockServer::start();
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        for (uri, name) in [
            (
                json!("zed:///agent/pasted-image?name=ignored"),
                "pasted-image.png",
            ),
            (json!("file:photo.jpg"), "photo.png"),
            (json!("file:///private-area/photo.jpg"), "photo.png"),
            (Value::Null, "image-1.png"),
        ] {
            let mut image = picture();
            let outside = uri == "file:///private-area/photo.jpg";
            image["uri"] = uri;
            let blob = json!({"type":"resource","resource":{
                "uri":"file:table.pdf","mimeType":null,"text":null,"blob":PDF}});
            let text = json!({"type":"resource","resource":{
                "uri":"untitled:note","text":"note","blob":null}});
            client.send(3, &session, &json!([task(), image, blob, text]));
            if outside {
                let request = permission(&mut client, "вне проекта").await;
                assert!(request.to_string().contains(name));
                client.choose(&request, "allow_once");
            }
            let request = permission(&mut client, name).await;
            assert!(request.to_string().contains("table.pdf"));
            client.choose(&request, "reject_once");
            assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
        }
    })
    .await;
    assert!(server.received().is_empty());
}

#[tokio::test]
async fn invalid_batches_never_reach_permission_or_upload() {
    let place = Place::new();
    let server = MockServer::start();
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        let mut many = vec![picture(); 11];
        many.push(task());
        for prompt in [
            json!([picture(), {"type":"text","text":" "}]),
            json!([task(), picture(), picture()]),
            json!([task(), {"type":"image","data":PDF,"mimeType":"application/pdf"}]),
            json!([task(), {"type":"image","data":PNG,"mimeType":"image/jpeg"}]),
            json!([task(), {"type":"image","uri":"file:photo.jpg","data":PDF,"mimeType":"image/png"}]),
            json!([task(), {"type":"image","uri":"file:secret.key","data":PNG,"mimeType":"image/png"}]),
            json!([task(), {"type":"image","uri":"untitled:secret.key","data":PNG,"mimeType":"image/png"}]),
            json!([task(), {"type":"resource","resource":{
                "uri":"file:photo.jpg","blob":PNG,"mimeType":"image/png"}}]),
            json!([task(), {"type":"image","data":"%%%=","mimeType":"image/png"}]),
            json!([task(), {"type":"resource","resource":{
                "uri":"file:///private-area/.env.pdf","mimeType":"application/pdf","blob":PDF}}]),
            json!([task(), {"type":"resource","resource":{
                "uri":"file:///private-area/form.pdf","mimeType":"image/png","blob":PDF}}]),
            json!([task(), {"type":"resource","resource":{
                "uri":"file:///private-area/form.pdf","blob":PDF,"text":"other"}}]),
            json!(many),
        ] {
            client.send(3, &session, &prompt);
            let reply = client.reply().await;
            assert_eq!(reply["error"]["code"], rpc::INVALID_PARAMS, "{reply}");
            assert!(!reply.to_string().contains("private-area"));
        }
    })
    .await;
    assert!(server.received().is_empty());
}

#[tokio::test]
async fn an_editor_buffer_keeps_its_read_rules_even_with_confirmations_disabled() {
    let place = Place::new();
    let server = MockServer::start();
    let base = place.load(&server.url());
    let load: Load = Arc::new(move |cwd| {
        let mut ctx = base(cwd)?;
        ctx.config.settings.skip_all_confirmations = true;
        ctx.config.settings.permissions.ask.push("read_file".into());
        ctx.config
            .settings
            .permissions
            .deny
            .push("read_file(closed.pdf)".into());
        Ok(ctx)
    });
    connect(&place, load, async |mut client| {
        let session = client.started().await;
        let buffer = |name: &str| {
            json!([task(), {"type":"resource","resource":{
            "uri": format!("file:{name}"), "mimeType":"application/pdf", "blob":PDF}}])
        };
        client.send(3, &session, &buffer("closed.pdf"));
        assert_eq!(client.error(&json!(3)).await, rpc::INVALID_PARAMS);
        let mut image = picture();
        image["uri"] = json!("file:closed.pdf");
        client.send(5, &session, &json!([task(), image]));
        assert_eq!(client.error(&json!(5)).await, rpc::INVALID_PARAMS);
        client.send(4, &session, &buffer("unsaved.pdf"));
        let request = permission(&mut client, "unsaved.pdf").await;
        client.choose(&request, "reject_once");
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
    })
    .await;
    assert!(server.received().is_empty());
}

#[tokio::test]
async fn cancel_stops_a_pending_upload_and_names_the_accepted_file() {
    let place = Place::new();
    let server = MockServer::start();
    expect_picture(&server, "processing");
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.send(3, &session, &json!([task(), picture()]));
        let consent = permission(&mut client, "бессрочно").await;
        client.choose(&consent, "allow_always");
        loop {
            let update = client.next().await;
            assert_eq!(update["method"], "session/update", "{update}");
            if update.to_string().contains("обрабатывает") {
                break;
            }
        }
        client.cancel(&session);
        assert_eq!(client.reply().await["result"]["stopReason"], "cancelled");
        assert!(client.shown().contains("image-1.png"));
        client.send(4, &session, &json!([task(), form()]));
        let outside = permission(&mut client, "вне проекта").await;
        client.choose(&outside, "reject_once");
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
    })
    .await;
    server.verify();
}

#[tokio::test]
async fn an_oversize_line_is_discarded_before_decoding_and_a_link_stays_text() {
    let place = Place::new();
    let server = MockServer::start();
    let answer = SseBuilder::answer("u1", "a1", "Ответ").into_bytes();
    expect_message(&server, MockResponse::sse(answer));
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        assert_eq!(rpc::MAX_LINE, 16 * 1024 * 1024);
        client.line(&"A".repeat(rpc::MAX_LINE + 1));
        assert_eq!(client.error(&Value::Null).await, rpc::INVALID_REQUEST);
        client.send(
            4,
            &session,
            &json!([task(), {
                "type":"resource_link","uri":"file:///absent.pdf","name":"absent.pdf"
            }]),
        );
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
    })
    .await;
    server.verify();
    let prompt = server.received()[1].json();
    assert!(prompt.get("attachments").is_none());
    assert!(
        prompt["content"]
            .as_str()
            .unwrap()
            .ends_with("Сравни/absent.pdf")
    );
}
