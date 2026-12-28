//! Reading a JSON response. Recovery can fetch a whole conversation after a stream was cut.

use std::time::Duration;

use bytes::Bytes;
use reqwest::{RequestBuilder, Response, StatusCode};

/// Room for several large messages, including the one that ended the stream.
pub(super) const LIMIT_MIB: usize = 64;
const LIMIT: usize = LIMIT_MIB * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Body {
    Ordinary,
    Conversation,
}

pub(super) enum ReadError {
    Transport(reqwest::Error),
    TooLarge,
}

impl ReadError {
    pub(super) fn can_retry(&self, idempotent: bool) -> bool {
        matches!(self, Self::Transport(e) if idempotent || e.is_connect())
    }
}

impl Body {
    pub(super) async fn read(
        self,
        request: RequestBuilder,
    ) -> Result<(StatusCode, Option<Duration>, Bytes), ReadError> {
        let response = request.send().await.map_err(ReadError::Transport)?;
        let status = response.status();
        let retry_after = super::retry_after(response.headers());
        let body = match self {
            Self::Ordinary => response.bytes().await.map_err(ReadError::Transport),
            Self::Conversation => conversation(response).await,
        };
        // The headers determine the HTTP error and retry even without its description.
        let bytes = if status.is_success() {
            body?
        } else {
            body.unwrap_or_default()
        };
        Ok((status, retry_after, bytes))
    }
}

async fn conversation(mut response: Response) -> Result<Bytes, ReadError> {
    if response.content_length().is_some_and(|n| n > LIMIT as u64) {
        return Err(ReadError::TooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(ReadError::Transport)? {
        if chunk.len() > LIMIT - bytes.len() {
            return Err(ReadError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes.into())
}
