//! A request to a server that is no tool call (a resource, a prompt): with the timeout of its tools, a
//! restart after a crash and the sign-in stored now, as for a call.

use std::sync::Arc;

use rmcp::service::{Peer, RoleClient, ServiceError};

use crate::server::Server;
use crate::{model_text, text};

/// Why there is no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub(crate) model: String,
    pub(crate) screen: String,
}

impl From<(String, String)> for Failure {
    fn from((model, screen): (String, String)) -> Self {
        Self { model, screen }
    }
}

impl Server {
    /// The answer to the request `make` sends. Dropped, it cancels the request.
    pub(crate) async fn request<T, F>(
        self: &Arc<Self>,
        make: impl Fn(Peer<RoleClient>) -> F + Send + Sync,
    ) -> Result<T, Failure>
    where
        T: Send,
        F: Future<Output = Result<T, ServiceError>> + Send,
    {
        // The second time with the sign-in stored now, if the server refused the one before.
        for _ in 0..2 {
            if let Some(answer) = self.request_once(&make).await? {
                return Ok(answer);
            }
        }
        Err(self.down_texts().into())
    }

    /// `None`: the server wants a sign-in, it did not take the request.
    async fn request_once<T, F>(
        self: &Arc<Self>,
        make: &(impl Fn(Peer<RoleClient>) -> F + Send + Sync),
    ) -> Result<Option<T>, Failure>
    where
        T: Send,
        F: Future<Output = Result<T, ServiceError>> + Send,
    {
        let (peer, connection) = self.peer().await?;
        let timeout = self.config.tool_timeout;
        let error = match tokio::time::timeout(timeout, make(peer)).await {
            Ok(Ok(answer)) => return Ok(Some(answer)),
            Ok(Err(error)) => error,
            Err(_) => {
                let (name, secs) = (self.name(), timeout.as_secs());
                let model = model_text::call_timeout(name, secs);
                return Err((model, text::no_answer(name, secs)).into());
            }
        };
        if self.lost_sign_in(&error, connection).await {
            return Ok(None);
        }
        if self.check_crashed().await {
            return Err(self.down_texts().into());
        }
        let why = self.clean(&error.to_string());
        Err(Failure {
            model: format!("{} {}: {why}", model_text::SERVER, self.name()),
            screen: format!("{} {}: {why}", text::SERVER, self.name()),
        })
    }
}
