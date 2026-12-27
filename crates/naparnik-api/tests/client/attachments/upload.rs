use std::future::{Future, pending};
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use naparnik_api::{ApiError, AttachmentErrorCode, AttachmentStatus, ErrorKind};
use naparnik_testkit::{Expectation, MockResponse, MockServer};
use serde_json::json;
use tokio::io::{AsyncRead, ReadBuf};
use tokio::time::{Sleep, sleep, timeout};

use super::{
    DATA, FILE, InterruptedReader, LIMIT, LOCAL, NAME, SIZE, UPLOAD, assert_interrupted,
    assert_private, builder, client, metadata,
};

fn expect_upload(server: &MockServer) {
    server.expect_request(
        Expectation::post(UPLOAD).respond(MockResponse::json(200, &metadata("uploaded"))),
    );
}

#[tokio::test]
async fn limit_counts_the_envelope_and_rejects_overflow_before_reading() {
    const MAX: u64 = 26_214_400;
    let server = MockServer::start();
    let (api, _) = client(&server);
    expect_upload(&server);
    api.upload_attachment(LOCAL, SIZE, DATA, |_| {}, pending())
        .await
        .unwrap();
    let envelope = server.received()[0].body.len() as u64 - SIZE;
    let fits = MAX - envelope;
    assert_eq!(naparnik_api::attachment_size_limit(NAME), fits);
    assert_eq!(
        naparnik_api::attachment_size_limit(&format!("\"{NAME}")),
        fits - 3
    );
    for size in [fits + 1, u64::MAX] {
        let err = api
            .upload_attachment(
                LOCAL,
                size,
                DATA,
                |_| panic!("read an oversized file"),
                pending(),
            )
            .await
            .unwrap_err();
        assert_eq!(
            err.error.attachment_code(),
            Some(AttachmentErrorCode::FileTooLarge)
        );
        assert_eq!(err.error.status(), None);
        assert_private(&err.to_string());
        assert_private(&format!("{err:?}"));
    }
    assert_eq!(server.received().len(), 1);
    expect_upload(&server);
    let reader = io::Cursor::new(vec![0u8; fits as usize]);
    api.upload_attachment(LOCAL, fits, reader, |_| {}, pending())
        .await
        .unwrap();
    let req = &server.received()[1];
    assert_eq!(req.header("content-length"), Some("26214400"));
    assert_eq!(req.body.len() as u64, MAX);
    assert!(req.body.ends_with(b"--\r\n"));
    server.verify();
}

#[tokio::test]
async fn both_short_and_surplus_readers_fail_before_the_closing_boundary() {
    for declared in [SIZE + 1, SIZE - 1, 0] {
        let server = MockServer::start();
        let (api, _) = client(&server);
        expect_upload(&server);
        let upload = api.upload_attachment(LOCAL, declared, DATA, |_| {}, pending());
        let err = timeout(LIMIT, upload).await.unwrap().unwrap_err();
        assert_eq!(err.error, ApiError::FileSizeMismatch);
        assert_private(&err.to_string());
        assert_interrupted(&server);
    }
}

struct SlowReader {
    pause: Pin<Box<Sleep>>,
    remaining: usize,
}

impl AsyncRead for SlowReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.remaining > 0 {
            ready!(self.pause.as_mut().poll(cx));
            self.remaining -= 1;
            buf.put_slice(DATA);
            self.pause = Box::pin(sleep(Duration::from_millis(100)));
        }
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn reaching_the_declared_size_still_requires_eof() {
    let server = MockServer::start();
    let (api, _) = client(&server);
    expect_upload(&server);
    let reader = SlowReader {
        pause: Box::pin(sleep(Duration::ZERO)),
        remaining: 2,
    };
    let upload = api.upload_attachment(LOCAL, SIZE, reader, |_| {}, pending());
    let err = timeout(LIMIT, upload).await.unwrap().unwrap_err();
    assert_eq!(err.error, ApiError::FileSizeMismatch);
    assert_interrupted(&server);
}

#[tokio::test]
async fn steady_progress_may_take_longer_than_the_request_timeout() {
    let server = MockServer::start();
    let api = builder(&server)
        .0
        .request_timeout(Duration::from_millis(600))
        .build()
        .unwrap();
    expect_upload(&server);
    let reader = SlowReader {
        pause: Box::pin(sleep(Duration::ZERO)),
        remaining: 10,
    };
    let upload = api.upload_attachment(LOCAL, 10 * SIZE, reader, |_| {}, pending());
    timeout(LIMIT, upload).await.unwrap().unwrap();
    server.verify();
}

#[tokio::test]
async fn a_stalled_reader_times_out() {
    let server = MockServer::start();
    let api = builder(&server)
        .0
        .request_timeout(Duration::from_millis(500))
        .build()
        .unwrap();
    expect_upload(&server);
    let reader = InterruptedReader {
        started: false,
        fail: false,
    };
    let upload = api.upload_attachment(LOCAL, 2 * SIZE, reader, |_| {}, pending());
    let err = timeout(LIMIT, upload).await.unwrap().unwrap_err();
    assert_eq!(err.error.kind(), ErrorKind::Timeout);
    assert_private(&err.to_string());
    assert_interrupted(&server);
}

#[tokio::test]
async fn only_a_drive_prefix_and_directories_are_removed() {
    let server = MockServer::start();
    let (api, _) = client(&server);
    for (name, expected) in [
        ("отчёт 10:30.pdf", "отчёт 10:30.pdf"),
        ("C:план.pdf", NAME),
        (r"C:\папка\план.pdf", NAME),
        ("folder/d:план.pdf", NAME),
    ] {
        let refusal = MockResponse::api_error(415, "unsupported_media_type", json!("unsupported"));
        server.expect_request(Expectation::post(UPLOAD).respond(refusal));
        let err = api
            .upload_attachment(name, SIZE, DATA, |_| {}, pending())
            .await
            .unwrap_err();
        assert_eq!(err.filename, expected);
        let body = server.received().last().unwrap().body_text();
        assert!(body.contains(&format!("filename=\"{expected}\"")));
        assert!(!body.contains("папка"));
    }
    server.verify();
}

#[tokio::test]
async fn http_success_can_return_a_terminal_status_and_an_earlier_odd_name() {
    let server = MockServer::start();
    let (api, _) = client(&server);
    for (status, expected) in [
        ("ready", AttachmentStatus::Ready),
        ("failed", AttachmentStatus::Failed),
    ] {
        for (original, cleaned) in [
            ("", "файл"),
            ("folder/..", "файл"),
            ("C:", "файл"),
            ("old:", "old:"),
            ("folder/temp\nname.pdf", "temp_name.pdf"),
            ("previous.pdf", "previous.pdf"),
        ] {
            let mut reply = metadata(status);
            reply["filename"] = json!(original);
            if status == "failed" {
                reply["kind"] = json!("image");
                reply["mime_type"] = json!("image/png");
            }
            server
                .expect_request(Expectation::post(UPLOAD).respond(MockResponse::json(200, &reply)));
            let file = api
                .upload_attachment(LOCAL, SIZE, DATA, |_| {}, pending())
                .await
                .unwrap();
            assert_eq!(file.uuid, FILE);
            assert_eq!(file.status, expected);
            assert_eq!(file.filename, cleaned);
        }
    }
    server.verify();
}
