//! Single-use file uploads and attachment metadata. No file paths or file contents in diagnostics.

use std::future::Future;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::task::{Poll, ready};
use std::time::Duration;

use bytes::Bytes;
use futures_util::future::{Either, select};
use reqwest::{Body, Method, header};
use serde::{Deserialize, Deserializer, Serialize};
use tokio::io::{AsyncRead, ReadBuf};
use tokio::sync::Notify;

use super::{Client, response};
use crate::{ApiError, TimeoutKind, text};

/// The server checks the declared size of the entire multipart body.
const MAX_UPLOAD_BYTES: u64 = 26_214_400;

/// The only part of a file sent with a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentRef {
    pub uuid: String,
}

/// Metadata common to POST and GET. In particular, never retain the GET preview.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Attachment {
    pub uuid: String,
    /// The service can return the name of an earlier upload of the same bytes.
    #[serde(deserialize_with = "decode_filename")]
    pub filename: String,
    pub mime_type: String,
    pub kind: AttachmentKind,
    pub size_bytes: u64,
    pub status: AttachmentStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Check the identity used for upload consent without exposing the client's key.
    pub fn uses_key(&self, key: &crate::ApiKey) -> bool {
        &self.key == key
    }

    /// Pass a bare name, the exact file size in bytes and a reader. The 25 MiB limit includes
    /// the multipart envelope. Check status even on HTTP 200: both Ready and Failed are terminal.
    /// Progress is cumulative file bytes read by the HTTP stack, not server acknowledgement.
    /// The request timeout limits silence between chunks and the wait for the final response.
    /// Pass a cancellation token's cancelled() future or std::future::pending().
    pub async fn upload_attachment(
        &self,
        filename: &str,
        size_bytes: u64,
        reader: impl AsyncRead + Unpin + Send + 'static,
        progress: impl FnMut(u64) + Send + 'static,
        cancel: impl Future<Output = ()>,
    ) -> Result<Attachment, UploadError> {
        let name = attachment_filename(filename);
        if invalid_name(name) || name.chars().any(char::is_control) {
            return Err(UploadError {
                filename: text::FILE.into(),
                error: ApiError::InvalidFilename,
                retry_after: None,
            });
        };
        let filename = name.replace(self.key.expose_secret(), "***");
        let mut retry_after = None;
        // A connection task may still own the body when the caller drops the request.
        let active = Arc::new(UploadState::default());
        let request = async {
            let url = self.url(&["attachments"], &[("wait", "false".into())]);
            let (content_type, length, body) = multipart(
                &filename,
                size_bytes,
                reader,
                progress,
                Arc::downgrade(&active),
            )?;
            let request = self
                .http
                .post(url)
                .header(header::CONTENT_TYPE, content_type)
                .header(header::CONTENT_LENGTH, length)
                .body(body);
            let upload = response::Body::Ordinary.read(request);
            let response = active
                .while_progressing(self.request_timeout, upload)
                .await?;
            let (status, delay, bytes) = response.map_err(|e| self.response_error(&e))?;
            retry_after = delay;
            if !status.is_success() {
                return Err(self.http_error(status.as_u16(), &bytes, delay));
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

    /// Call only for a non-terminal status. An upload can already be Ready or Failed.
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

/// Handle both path conventions on every host, including Windows drive-relative names.
pub fn attachment_filename(name: &str) -> &str {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    match name.as_bytes() {
        [letter, b':', ..] if letter.is_ascii_alphabetic() => &name[2..],
        _ => name,
    }
}

fn invalid_name(name: &str) -> bool {
    matches!(name.trim(), "" | "." | "..")
}

fn decode_filename<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let raw = Option::<String>::deserialize(deserializer)?.unwrap_or_default();
    let name = attachment_filename(&raw);
    Ok(if invalid_name(name) {
        text::FILE.to_owned()
    } else {
        name.replace(char::is_control, "_")
    })
}

#[derive(Default)]
struct UploadState {
    progress: Notify,
    mismatch: AtomicBool,
}

impl UploadState {
    // Keep polling the same request across progress notifications. The closing boundary starts
    // one last timeout for the complete response, including the body.
    async fn while_progressing<T>(
        &self,
        limit: Duration,
        request: impl Future<Output = T>,
    ) -> Result<T, ApiError> {
        let idle = async {
            while tokio::time::timeout(limit, self.progress.notified())
                .await
                .is_ok()
            {}
        };
        let result = match select(pin!(request), pin!(idle)).await {
            Either::Left((response, _)) => Ok(response),
            Either::Right(_) => Err(ApiError::Timeout {
                kind: TimeoutKind::Request,
            }),
        };
        if self.mismatch.load(Ordering::Acquire) {
            return Err(ApiError::FileSizeMismatch);
        }
        result
    }
}

/// Largest payload for a bare file name. Random boundary values always have the same width.
pub fn attachment_size_limit(filename: &str) -> u64 {
    let (header, tail) = envelope(filename, &boundary(0, 0));
    MAX_UPLOAD_BYTES.saturating_sub((header.len() + tail.len()) as u64)
}

fn boundary(first: u64, second: u64) -> String {
    format!("naparnik-{first:016x}{second:016x}")
}

fn envelope(filename: &str, boundary: &str) -> (Bytes, Bytes) {
    let quoted = filename.replace('"', "%22");
    let header = Bytes::from(format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{quoted}\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    ));
    let tail = Bytes::from(format!("\r\n--{boundary}--\r\n"));
    (header, tail)
}

// One part, delimited independently of the name and data. Only the header and the current
// chunk need buffering. Never forward a reader's error text (it can include the local path).
fn multipart(
    filename: &str,
    size_bytes: u64,
    mut reader: impl AsyncRead + Unpin + Send + 'static,
    mut progress: impl FnMut(u64) + Send + 'static,
    active: Weak<UploadState>,
) -> Result<(String, u64, Body), ApiError> {
    let random = RandomState::new();
    let boundary = boundary(random.hash_one(0u8), random.hash_one(1u8));
    let content_type = format!("multipart/form-data; boundary={boundary}");
    let (header, tail) = envelope(filename, &boundary);
    let length = size_bytes.saturating_add((header.len() + tail.len()) as u64);
    if length > MAX_UPLOAD_BYTES {
        return Err(ApiError::FileTooLarge);
    }
    let mut header = Some(header);
    let mut tail = Some(tail);
    let mut buffer = vec![0; 32 * 1024];
    let mut total = 0u64;
    let stream = futures_util::stream::poll_fn(move |cx| {
        if tail.is_none() {
            return Poll::Ready(None);
        }
        let Some(state) = active.upgrade() else {
            return Poll::Ready(Some(Err(io::Error::from(io::ErrorKind::Interrupted))));
        };
        if let Some(bytes) = header.take() {
            state.progress.notify_one();
            return Poll::Ready(Some(Ok(bytes)));
        }
        let mut buf = ReadBuf::new(&mut buffer);
        if let Err(error) = ready!(Pin::new(&mut reader).poll_read(cx, &mut buf)) {
            return Poll::Ready(Some(Err(io::Error::from(error.kind()))));
        }
        total += buf.filled().len() as u64;
        // Require EOF even after the last expected byte. Never let the transport truncate
        // surplus data at Content-Length before the closing boundary has been written.
        let eof = buf.filled().is_empty();
        if total > size_bytes || (eof && total != size_bytes) {
            state.mismatch.store(true, Ordering::Release);
            return Poll::Ready(Some(Err(io::Error::from(io::ErrorKind::InvalidData))));
        }
        state.progress.notify_one();
        if eof {
            return Poll::Ready(tail.take().map(Ok));
        }
        progress(total);
        Poll::Ready(Some(Ok(Bytes::copy_from_slice(buf.filled()))))
    });
    Ok((content_type, length, Body::wrap_stream(stream)))
}
