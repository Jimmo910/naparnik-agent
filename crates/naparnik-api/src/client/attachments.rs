//! Single-use file uploads and attachment metadata. No file paths or file contents in diagnostics.

use std::future::Future;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::pin::{Pin, pin};
use std::sync::{Arc, Weak};
use std::task::{Poll, ready};
use std::time::Duration;

use bytes::Bytes;
use futures_util::future::{Either, select};
use reqwest::{Body, Method, header};
use serde::{Deserialize, Deserializer, Serialize};
use tokio::io::{AsyncRead, ReadBuf};

use super::{Client, read_response};
use crate::{ApiError, text};

/// The only part of a file sent with a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentRef {
    pub uuid: String,
}

/// Metadata common to POST and GET. In particular, never retain the GET preview.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Attachment {
    pub uuid: String,
    #[serde(deserialize_with = "decode_filename")]
    pub filename: String,
    pub mime_type: String,
    pub kind: AttachmentKind,
    pub size_bytes: u64,
    pub status: AttachmentStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Document,
    Image,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
pub enum AttachmentStatus {
    Uploaded,
    Processing,
    Ready,
    Failed,
    Unknown(String),
}

impl From<String> for AttachmentStatus {
    fn from(status: String) -> Self {
        match status.as_str() {
            "uploaded" => Self::Uploaded,
            "processing" => Self::Processing,
            "ready" => Self::Ready,
            "failed" => Self::Failed,
            _ => Self::Unknown(status),
        }
    }
}

/// A reader cannot be replayed. The caller decides whether to open another one after a failure.
#[derive(Debug, thiserror::Error)]
#[error("{filename}: {error}")]
pub struct UploadError {
    pub filename: String,
    #[source]
    pub error: ApiError,
    /// Server's Retry-After in seconds, if present.
    pub retry_after: Option<Duration>,
}

impl Client {
    /// Upload one file. Pass its bare name and a reader, e.g. an open file or a cursor.
    /// Progress is cumulative file bytes read by the HTTP stack, not server acknowledgement.
    /// Pass a cancellation token's cancelled() future or std::future::pending().
    pub async fn upload_attachment(
        &self,
        filename: &str,
        reader: impl AsyncRead + Unpin + Send + 'static,
        progress: impl FnMut(u64) + Send + 'static,
        cancel: impl Future<Output = ()>,
    ) -> Result<Attachment, UploadError> {
        let Some(name) = basename(filename) else {
            return Err(UploadError {
                filename: text::FILE.into(),
                error: ApiError::InvalidFilename,
                retry_after: None,
            });
        };
        let filename = name.replace(self.key.expose_secret(), "***");
        let mut retry_after = None;
        // A connection task may still own the body when the caller drops the request.
        let active = Arc::new(());
        let request = async {
            let url = self.url(&["attachments"], &[("wait", "false".into())]);
            let (content_type, body) =
                multipart(&filename, reader, progress, Arc::downgrade(&active));
            let request = self
                .http
                .post(url)
                .header(header::CONTENT_TYPE, content_type)
                .timeout(self.request_timeout)
                .body(body);
            let (status, delay, bytes) = read_response(request)
                .await
                .map_err(|e| self.transport_error(&e))?;
            retry_after = delay;
            if !status.is_success() {
                return Err(self.http_error(status.as_u16(), &bytes));
            }
            self.parse(&bytes)
        };
        cancellable(cancel, request)
            .await
            .map_err(|error| UploadError {
                filename,
                error,
                retry_after,
            })
    }

    /// GET /attachments/{uuid}, with the ordinary GET retry policy.
    pub async fn get_attachment(&self, uuid: &str) -> Result<Attachment, ApiError> {
        let url = self.url(&["attachments", uuid], &[]);
        let bytes = self.call(Method::GET, url, None).await?;
        self.parse(&bytes)
    }

    /// Poll after each interval, including before the first GET. Returns Ready or Failed.
    /// None means the total time limit elapsed, including any request and retry delays.
    pub async fn wait_for_attachment(
        &self,
        uuid: &str,
        interval: Duration,
        limit: Duration,
        cancel: impl Future<Output = ()>,
    ) -> Result<Option<Attachment>, ApiError> {
        let poll = async {
            if limit.is_zero() {
                return Ok(None);
            }
            loop {
                (self.sleep)(interval).await;
                let file = self.get_attachment(uuid).await?;
                if matches!(
                    file.status,
                    AttachmentStatus::Ready | AttachmentStatus::Failed
                ) {
                    return Ok(Some(file));
                }
            }
        };
        cancellable(cancel, async {
            tokio::time::timeout(limit, poll).await.unwrap_or(Ok(None))
        })
        .await
    }
}

async fn cancellable<T>(
    cancel: impl Future<Output = ()>,
    operation: impl Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
    match select(pin!(cancel), pin!(operation)).await {
        Either::Left(_) => Err(ApiError::Cancelled),
        Either::Right((result, _)) => result,
    }
}

// Handle both path conventions on every host, including Windows drive-relative names.
fn basename(name: &str) -> Option<&str> {
    let name = name.rsplit(['/', '\\', ':']).next()?;
    (!matches!(name, "" | "." | "..") && !name.chars().any(char::is_control)).then_some(name)
}

fn decode_filename<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let raw = String::deserialize(deserializer)?;
    basename(&raw)
        .map(str::to_owned)
        .ok_or_else(|| serde::de::Error::custom(text::INVALID_FILENAME))
}

// One part, delimited independently of the name and data. Only the header and the current
// chunk need buffering. Never forward a reader's error text (it can include the local path).
fn multipart(
    filename: &str,
    mut reader: impl AsyncRead + Unpin + Send + 'static,
    mut progress: impl FnMut(u64) + Send + 'static,
    active: Weak<()>,
) -> (String, Body) {
    let random = RandomState::new();
    let boundary = format!(
        "naparnik-{:016x}{:016x}",
        random.hash_one(0u8),
        random.hash_one(1u8)
    );
    let content_type = format!("multipart/form-data; boundary={boundary}");
    let quoted = filename.replace('"', "%22");
    let mut header = Some(Bytes::from(format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{quoted}\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    )));
    let mut tail = Some(Bytes::from(format!("\r\n--{boundary}--\r\n")));
    let mut buffer = vec![0; 32 * 1024];
    let mut total = 0u64;
    let stream = futures_util::stream::poll_fn(move |cx| {
        if tail.is_none() {
            return Poll::Ready(None);
        }
        if active.upgrade().is_none() {
            return Poll::Ready(Some(Err(io::Error::from(io::ErrorKind::Interrupted))));
        }
        if let Some(bytes) = header.take() {
            return Poll::Ready(Some(Ok(bytes)));
        }
        let mut buf = ReadBuf::new(&mut buffer);
        if let Err(error) = ready!(Pin::new(&mut reader).poll_read(cx, &mut buf)) {
            return Poll::Ready(Some(Err(io::Error::from(error.kind()))));
        }
        if buf.filled().is_empty() {
            return Poll::Ready(tail.take().map(Ok));
        }
        total += buf.filled().len() as u64;
        progress(total);
        Poll::Ready(Some(Ok(Bytes::copy_from_slice(buf.filled()))))
    });
    (content_type, Body::wrap_stream(stream))
}
