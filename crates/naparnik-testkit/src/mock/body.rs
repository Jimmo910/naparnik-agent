//! Full responses and a two-part SSE response synchronized with a test driver.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{StreamExt as _, stream};
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::Frame;
use tokio::sync::Notify;

use super::{Body, MockResponse, ResponseBody};

pub(super) fn full(bytes: Vec<u8>) -> Body {
    Full::new(Bytes::from(bytes))
        .map_err(|never: Infallible| match never {})
        .boxed()
}

#[derive(Debug, Clone)]
pub(super) struct Paused {
    prefix: Vec<u8>,
    release: Arc<Notify>,
    suffix: Vec<u8>,
}

impl MockResponse {
    /// Sends the first SSE part, then waits for a permit before sending the final part.
    /// A missing permit breaks the stream after 45 seconds instead of finishing it silently.
    pub fn sse_paused(prefix: Vec<u8>, release: Arc<Notify>, suffix: Vec<u8>) -> Self {
        let body = ResponseBody::Paused(Paused {
            prefix,
            release,
            suffix,
        });
        Self::with_body(200, "text/event-stream", body)
    }
}

impl Paused {
    pub(super) fn body(self, abort: bool) -> Body {
        let Self {
            prefix,
            release,
            suffix,
        } = self;
        let prefix = stream::once(async move { Ok(Frame::data(Bytes::from(prefix))) });
        let suffix = stream::once(async move {
            tokio::time::timeout(Duration::from_secs(45), release.notified())
                .await
                .map_err(|e| std::io::Error::other(format!("mock SSE barrier: {e}")))?;
            Ok(Frame::data(Bytes::from(suffix)))
        });
        let ending = stream::once(async move {
            if abort {
                tokio::time::sleep(Duration::from_millis(30)).await;
                Some(Err(std::io::Error::other("mock: connection aborted")))
            } else {
                None
            }
        })
        .filter_map(std::future::ready);
        BodyExt::boxed(StreamBody::new(prefix.chain(suffix).chain(ending)))
    }
}
