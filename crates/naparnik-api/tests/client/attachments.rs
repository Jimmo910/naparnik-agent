use std::future::{pending, ready};
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::StreamExt;
use naparnik_api::{
    ApiError, AttachmentErrorCode, AttachmentKind, AttachmentRef, AttachmentStatus, ClientTool,
    ErrorKind, OutgoingMessage, Role, StreamEvent, ToolContent, ToolStatus,
};
use naparnik_testkit::{Expectation, MockResponse, MockServer};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, ReadBuf};

use super::{C, FAKE_KEY, builder, client, path};

#[path = "attachments/packets.rs"]
mod packets;
#[path = "attachments/upload.rs"]
mod upload;

const FILE: &str = "00000000-0000-4000-8000-000000000090";
const MSG: &str = "00000000-0000-4000-8000-000000000091";
const UPLOAD: &str = "/public/v1/attachments?wait=false";
const LOCAL: &str = r"private-folder\subdir/план.pdf";
const NAME: &str = "план.pdf";
const DATA: &[u8] = b"\0\xff\r\n";
const SIZE: u64 = DATA.len() as u64;
const LIMIT: Duration = Duration::from_secs(5);

fn metadata(status: &str) -> Value {
    json!({
        "uuid":FILE, "filename":NAME, "mime_type":"application/pdf",
        "kind":"document", "size_bytes":4, "status":status
    })
}

fn get() -> Expectation {
    Expectation::get(&path(&format!("/attachments/{FILE}"))).empty_body()
}

fn reference() -> AttachmentRef {
    AttachmentRef { uuid: FILE.into() }
}

fn assert_private(shown: &str) {
    assert!(shown.contains(NAME), "{shown}");
    assert!(!shown.contains("private-folder"), "{shown}");
    assert!(!shown.contains("subdir"), "{shown}");
    assert!(!shown.contains(FAKE_KEY));
}

#[tokio::test]
async fn multipart_has_one_binary_part_and_counts_only_file_bytes() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(UPLOAD).respond(MockResponse::json(201, &metadata("uploaded"))),
    );
    let (api, _) = client(&server);
    let counts = Arc::new(Mutex::new(Vec::new()));
    let progress = Arc::clone(&counts);
    let data = vec![0xffu8; 150_000];
    let mut reply = metadata("processing");
    reply["size_bytes"] = json!(data.len());
    reply["filename"] = json!("original.pdf");
    server.expect_request(Expectation::post(UPLOAD).respond(MockResponse::json(200, &reply)));
    let file = api
        .upload_attachment(LOCAL, SIZE, DATA, |_| {}, pending())
        .await
        .unwrap();
    assert_eq!(file.uuid, FILE);
    assert_eq!(file.filename, NAME);
    assert_eq!(file.mime_type, "application/pdf");
    assert_eq!(file.kind, AttachmentKind::Document);
    assert_eq!(file.size_bytes, 4);
    assert_eq!(file.status, AttachmentStatus::Uploaded);
    let second = api
        .upload_attachment(
            r"private-folder\subdir\copy.pdf",
            data.len() as u64,
            io::Cursor::new(data),
            move |n| progress.lock().unwrap().push(n),
            pending(),
        )
        .await
        .unwrap();
    assert_eq!(second.filename, "original.pdf");
    let counts = counts.lock().unwrap();
    assert!(counts.len() > 1);
    assert!(counts.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(counts.last(), Some(&150_000));
    let received = server.received();
    let req = &received[0];
    assert_eq!(
        req.header("authorization"),
        Some(format!("Bearer {FAKE_KEY}").as_str())
    );
    let boundary = req
        .header("content-type")
        .unwrap()
        .strip_prefix("multipart/form-data; boundary=")
        .unwrap();
    assert!(!boundary.is_empty() && boundary.len() <= 70);
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{NAME}\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(DATA);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    assert_eq!(req.body, body);
    assert_eq!(
        req.header("content-length"),
        Some(body.len().to_string().as_str())
    );
    assert_eq!(req.header("transfer-encoding"), None);
    let second_body = received[1].body_text();
    assert!(second_body.contains("filename=\"copy.pdf\""));
    assert!(!second_body.contains("subdir"));
    server.verify();
}

#[tokio::test]
async fn metadata_and_polling_preserve_new_statuses_and_stop_at_terminal_states() {
    use AttachmentStatus::{Failed, Processing, Ready, Unknown, Uploaded};
    let server = MockServer::start();
    let (api, sleeps) = client(&server);
    for (status, expected) in [
        ("uploaded", Uploaded),
        ("processing", Processing),
        ("queued", Unknown("queued".into())),
        ("ready", Ready),
        ("failed", Failed),
    ] {
        let mut reply = metadata(status);
        if status == "ready" {
            reply["details"] = json!({"processed_lines":2, "preview":"omit this"});
        }
        server.expect_request(get().respond(MockResponse::json(200, &reply)));
        let file = api.get_attachment(FILE).await.unwrap();
        assert_eq!(file.status, expected);
        assert!(!format!("{file:?}").contains("omit this"));
    }
    for status in ["uploaded", "queued", "processing", "ready", "failed"] {
        server.expect_request(get().respond(MockResponse::json(200, &metadata(status))));
    }
    let interval = Duration::from_secs(3);
    for expected in [Ready, Failed] {
        let file = api
            .wait_for_attachment(FILE, interval, LIMIT, pending())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(file.status, expected);
    }
    assert_eq!(*sleeps.lock().unwrap(), [interval; 5]);
    let mut image = metadata("ready");
    image["kind"] = json!("image");
    image["filename"] = json!(r"subdir\photo.png");
    image["mime_type"] = json!("image/png");
    server.expect_request(get().respond(MockResponse::json(200, &image)));
    let file = api.get_attachment(FILE).await.unwrap();
    assert_eq!(file.filename, "photo.png");
    assert_eq!(file.kind, AttachmentKind::Image);
    server.verify();
}

#[tokio::test]
async fn wait_limit_and_cancellation_interrupt_sleep_and_in_flight_get() {
    let server = MockServer::start();
    let (b, _) = builder(&server);
    let api = b
        .sleep_fn(Arc::new(|_| Box::pin(pending())))
        .build()
        .unwrap();
    let short = Duration::from_millis(25);
    let result = api.wait_for_attachment(FILE, LIMIT, short, pending()).await;
    assert_eq!(result.unwrap(), None);
    let result = api.wait_for_attachment(FILE, LIMIT, LIMIT, ready(())).await;
    assert_eq!(result, Err(ApiError::Cancelled));
    let (api, _) = client(&server);
    let result = api
        .wait_for_attachment(FILE, short, Duration::ZERO, pending())
        .await;
    assert_eq!(result.unwrap(), None);
    server.expect_request(get().respond(MockResponse::json(200, &metadata("ready")).delay(LIMIT)));
    let cancel = async {
        while server.received().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let result = api.wait_for_attachment(FILE, short, LIMIT, cancel).await;
    assert_eq!(result, Err(ApiError::Cancelled));
    server.verify();
}

#[tokio::test]
async fn attachment_refs_round_trip_in_user_echo_and_history() {
    let server = MockServer::start();
    let (api, _) = client(&server);
    let refs = json!([{"uuid":FILE}]);
    let echo = json!({
        "uuid":MSG, "parent_uuid":null, "role":"user", "type":"chat_skill_user",
        "content":null, "content_delta":null, "finished":true,
        "details":{"max_context_length":null}, "usage":null, "attachments":refs
    });
    let messages = path(&format!("/conversations/{C}/messages"));
    let query = OutgoingMessage::user(None, "sum", vec![]).with_attachments(vec![reference()]);
    assert_eq!(query.attachments(), &[reference()]);
    let final_packet =
        json!({"uuid":C, "role":"assistant","finished":true,"content":{"content":"4"}});
    server.expect_request(
        Expectation::post(&messages)
            .json_body(json!({"parent_uuid":null,"content":"sum","role":"user","attachments":refs}))
            .respond(MockResponse::sse(format!(
                "data: {echo}\n\ndata: {final_packet}\n\n"
            ))),
    );
    let mut events = api.send_message(C, &query).await.unwrap();
    let event = events.next().await.unwrap().unwrap();
    assert!(matches!(&event, StreamEvent::Echo { uuid, .. } if uuid == MSG));
    assert_eq!(event.attachments(), Some([reference()].as_slice()));
    let serialized = serde_json::to_value(&event).unwrap();
    assert_eq!(serialized["role"], "user");
    assert_eq!(serialized["attachments"], refs);
    assert_eq!(events.next().await.unwrap().unwrap().attachments(), None);
    assert!(events.next().await.is_none());
    server.expect_request(
        Expectation::get(&path(&format!("/conversations/{C}"))).respond(MockResponse::json(
            200,
            &json!({"uuid":C,"messages":[
                {"uuid":MSG, "role":"user", "content":"sum", "attachments":refs},
                {"uuid":C, "role":"assistant", "content":{"content":"4"}}
            ]}),
        )),
    );
    let history = api.get_conversation(C).await.unwrap();
    assert_eq!(history.messages[0].user_text(), Some("sum"));
    assert_eq!(history.attachments(MSG), Some([reference()].as_slice()));
    assert_eq!(history.attachments(C), None);
    server.verify();
}

#[tokio::test]
async fn old_bodies_are_identical_and_tool_messages_cannot_send_refs() {
    let server = MockServer::start();
    let (api, _) = client(&server);
    let tool = ClientTool {
        name: "count".into(),
        description: "sum".into(),
        parameters: json!({}),
    };
    let plain = OutgoingMessage::user(Some(MSG.into()), "sum", vec![tool]).without_generation();
    let results = OutgoingMessage::tool_results(
        MSG,
        vec![ToolContent {
            tool_call_id: "call".into(),
            status: ToolStatus::Accepted,
            content: None,
        }],
    )
    .with_attachments(vec![reference()]);
    let old_user = format!(
        r#"{{"parent_uuid":"{MSG}","role":"user","content":"sum","tools":[{{"name":"count","description":"sum","parameters":{{}}}}],"no_generate":true}}"#
    );
    let old_tool = format!(
        r#"{{"parent_uuid":"{MSG}","role":"tool","content":[{{"tool_call_id":"call","status":"accepted","content":null}}]}}"#
    );
    for (message, expected) in [(plain, old_user), (results, old_tool)] {
        server.expect_request(
            Expectation::post(&path(&format!("/conversations/{C}/messages")))
                .respond(MockResponse::sse(b"".to_vec())),
        );
        drop(api.send_message(C, &message).await.unwrap());
        assert_eq!(server.received().last().unwrap().body, expected.as_bytes());
    }
    let mut changed =
        OutgoingMessage::user(None, "sum", vec![]).with_attachments(vec![reference()]);
    changed.role = Role::Tool;
    assert!(changed.attachments().is_empty());
    assert!(
        serde_json::to_value(changed)
            .unwrap()
            .get("attachments")
            .is_none()
    );
    let empty = OutgoingMessage::user(None, "  ", vec![]).with_attachments(vec![reference()]);
    assert!(serde_json::to_value(empty).is_err());
    server.verify();
}

#[tokio::test]
async fn upload_errors_keep_the_name_and_code_but_hide_the_directory_and_key() {
    use AttachmentErrorCode::{FileTooLarge, TooManyAttachments, UnsupportedMediaType};
    let server = MockServer::start();
    let (api, _) = client(&server);
    for (http, code, kind, attachment) in [
        (401, "no_token", ErrorKind::Unauthorized, None),
        (401, "invalid_token", ErrorKind::Unauthorized, None),
        (401, "token_not_found", ErrorKind::Unauthorized, None),
        (403, "access_denied", ErrorKind::AccessDenied, None),
        (404, "resource_not_found", ErrorKind::NotFound, None),
        (413, "file_too_large", ErrorKind::Other, Some(FileTooLarge)),
        (
            415,
            "unsupported_media_type",
            ErrorKind::Other,
            Some(UnsupportedMediaType),
        ),
        (422, "validation", ErrorKind::Validation, None),
        (
            422,
            "too_many_attachments",
            ErrorKind::Validation,
            Some(TooManyAttachments),
        ),
        (429, "rate_limit_exceeded", ErrorKind::RateLimited, None),
    ] {
        let reply = MockResponse::api_error(http, code, json!(format!("bad {FAKE_KEY}")))
            .header("Retry-After", "7");
        server.expect_request(Expectation::post(UPLOAD).respond(reply));
        let err = api
            .upload_attachment(LOCAL, SIZE, DATA, |_| {}, pending())
            .await
            .unwrap_err();
        assert_private(&err.to_string());
        assert_private(&format!("{err:?}"));
        assert!(err.to_string().contains("***"));
        assert_eq!(err.retry_after, Some(Duration::from_secs(7)));
        assert_eq!(err.error.status(), Some(http));
        assert_eq!(err.error.error_type(), Some(code));
        assert_eq!(err.error.kind(), kind);
        assert_eq!(err.error.attachment_code(), attachment);
        assert_private(&server.received().last().unwrap().body_text());
    }
    server.verify();
}

#[tokio::test]
async fn object_errors_retain_the_file_and_status_before_and_during_streams() {
    use AttachmentErrorCode::{NotReady, ProcessingFailed};
    let server = MockServer::start();
    let (api, _) = client(&server);
    let message = OutgoingMessage::user(None, "sum", vec![]).with_attachments(vec![reference()]);
    let messages = path(&format!("/conversations/{C}/messages"));
    for (http, code, status, expected) in [
        (409, "attachment_not_ready", "processing", NotReady),
        (
            422,
            "attachment_processing_failed",
            "failed",
            ProcessingFailed,
        ),
    ] {
        let object = json!({"message":format!("detail {FAKE_KEY}"),
            "attachment_uuid": FILE, "status":status});
        let packet = json!({"error":object, "error_type":code});
        server.expect_request(Expectation::post(UPLOAD).respond(MockResponse::json(http, &packet)));
        let upload = api
            .upload_attachment(LOCAL, SIZE, DATA, |_| {}, pending())
            .await
            .unwrap_err();
        assert_private(&upload.to_string());
        assert_private(&format!("{upload:?}"));
        assert_private(&server.received().last().unwrap().body_text());
        server.expect_request(
            Expectation::post(&messages).respond(MockResponse::json(http, &packet)),
        );
        server.expect_request(
            Expectation::post(&messages).respond(MockResponse::sse(format!("data: {packet}\n\n"))),
        );
        let before = api.send_message(C, &message).await.err().unwrap();
        let mut stream = api.send_message(C, &message).await.unwrap();
        let during = stream.next().await.unwrap().unwrap_err();
        assert!(stream.next().await.is_none());
        assert_eq!(before.status(), Some(http));
        assert_eq!(during.status(), None);
        for err in [before, during, upload.error] {
            assert_eq!(err.error_type(), Some(code));
            assert_eq!(err.attachment_code(), Some(expected));
            assert_ne!(err.kind(), ErrorKind::Conflict);
            let details = err.attachment().unwrap();
            assert_eq!(details.attachment_uuid, FILE);
            assert_eq!(details.status, AttachmentStatus::from(status.to_owned()));
            assert!(err.to_string().contains("detail ***"));
            assert!(!format!("{err:?}").contains(FAKE_KEY));
        }
    }
    server.verify();
}

#[tokio::test]
async fn metadata_hides_keys_in_nested_error_fields_and_rejects_redirects() {
    let server = MockServer::start();
    let (api, _) = client(&server);
    let bad = json!({"message":FAKE_KEY, "attachment_uuid":FAKE_KEY, "status":FAKE_KEY});
    server.expect_request(get().respond(MockResponse::api_error(409, "attachment_not_ready", bad)));
    let error = api.get_attachment(FILE).await.unwrap_err();
    assert!(!format!("{error} {error:?}").contains(FAKE_KEY));
    assert_eq!(error.attachment().unwrap().attachment_uuid, "***");
    let redirect = MockResponse::json(307, &metadata("ready")).header("Location", "/unexpected");
    server.expect_request(get().respond(redirect));
    assert_eq!(
        api.get_attachment(FILE).await.unwrap_err().status(),
        Some(307)
    );
    server.verify();
}

#[tokio::test]
async fn upload_redirect_decode_disconnect_and_timeout_never_expose_the_path() {
    let server = MockServer::start();
    let (api, _) = client(&server);
    for (reply, kind) in [
        (
            MockResponse::json(307, &metadata("ready")).header("Location", "/unexpected"),
            ErrorKind::Other,
        ),
        (
            MockResponse::json(200, &json!({"uuid":FAKE_KEY})),
            ErrorKind::Decode,
        ),
        (MockResponse::disconnect(), ErrorKind::Network),
        (
            MockResponse::json(200, &metadata("ready")).delay(LIMIT),
            ErrorKind::Timeout,
        ),
    ] {
        server.expect_request(Expectation::post(UPLOAD).respond(reply));
        let short = builder(&server)
            .0
            .request_timeout(Duration::from_secs(1))
            .build()
            .unwrap();
        let client = if kind == ErrorKind::Timeout {
            &short
        } else {
            &api
        };
        let err = client
            .upload_attachment(LOCAL, SIZE, DATA, |_| {}, pending())
            .await
            .unwrap_err();
        assert_eq!(err.error.kind(), kind);
        assert_private(&err.to_string());
        assert_private(&format!("{err:?}"));
        assert_private(&server.received().last().unwrap().body_text());
    }
    server.verify();
}

struct InterruptedReader {
    started: bool,
    fail: bool,
}

impl AsyncRead for InterruptedReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if !self.started {
            self.started = true;
            buf.put_slice(DATA);
            Poll::Ready(Ok(()))
        } else if self.fail {
            Poll::Ready(Err(io::Error::other(format!("{LOCAL} {FAKE_KEY}"))))
        } else {
            Poll::Pending
        }
    }
}

#[tokio::test]
async fn interrupted_reader_neither_finishes_upload_nor_leaks_its_error() {
    for fail in [false, true] {
        let server = MockServer::start();
        let (api, _) = client(&server);
        server.expect_request(
            Expectation::post(UPLOAD).respond(MockResponse::json(200, &metadata("ready"))),
        );
        let started = Arc::new(tokio::sync::Notify::new());
        let progress = Arc::clone(&started);
        let cancel = async {
            if fail {
                pending::<()>().await;
            }
            started.notified().await;
        };
        let reader = InterruptedReader {
            started: false,
            fail,
        };
        let request = api.upload_attachment(
            LOCAL,
            SIZE,
            reader,
            move |n| {
                assert_eq!(n, DATA.len() as u64);
                progress.notify_one();
            },
            cancel,
        );
        let err = tokio::time::timeout(LIMIT, request)
            .await
            .unwrap()
            .unwrap_err();
        assert_private(&err.to_string());
        assert_private(&format!("{err:?}"));
        if fail {
            assert_eq!(err.error.kind(), ErrorKind::Network);
        } else {
            assert_eq!(err.error, ApiError::Cancelled);
        }
        assert_interrupted(&server);
    }
}

fn assert_interrupted(server: &MockServer) {
    // Hyper can abort before flushing headers. The mock records an incomplete body as empty.
    if let Err(reason) = server.try_verify() {
        assert!(
            reason.contains("expected request was not received"),
            "{reason}"
        );
    }
    let received = server.received();
    assert!(received.len() <= 1);
    assert!(
        received
            .iter()
            .all(|r| r.path == UPLOAD && r.body.is_empty())
    );
}

#[tokio::test]
async fn cancelled_and_invalid_names_send_nothing() {
    let server = MockServer::start();
    let (api, _) = client(&server);
    let err = api
        .upload_attachment(LOCAL, SIZE, DATA, |_| {}, ready(()))
        .await
        .unwrap_err();
    assert_eq!(err.error, ApiError::Cancelled);
    assert_private(&err.to_string());
    for invalid in ["private-folder/", ".", "..", "bad\r\ninjected.pdf"] {
        let err = api
            .upload_attachment(invalid, SIZE, DATA, |_| {}, pending())
            .await
            .unwrap_err();
        assert!(!err.to_string().contains("private-folder"));
        assert!(!err.to_string().contains("injected"));
    }
    server.verify();
}

#[tokio::test]
async fn quoted_filename_cannot_add_another_part_or_echo_a_key() {
    let server = MockServer::start();
    let (api, _) = client(&server);
    let reply = MockResponse::api_error(415, "unsupported_media_type", json!("bad file"));
    server.expect_request(Expectation::post(UPLOAD).respond(reply));
    let name = format!("private-folder/{FAKE_KEY}\"{NAME}");
    let err = api
        .upload_attachment(&name, SIZE, DATA, |_| {}, pending())
        .await
        .unwrap_err();
    assert_private(&err.to_string());
    assert_private(&format!("{err:?}"));
    let body = server.received()[0].body_text();
    assert_private(&body);
    assert!(body.contains(&format!("filename=\"***%22{NAME}\"")));
    let req = &server.received()[0];
    assert_eq!(
        req.header("content-length"),
        Some(req.body.len().to_string().as_str())
    );
    server.verify();
}
