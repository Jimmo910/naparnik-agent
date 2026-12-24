//! A request to a server that is no tool call (a resource, a prompt): with a restart after a crash and
//! the sign-in stored now, as for a call, all within the time of a call of its tools.

use std::sync::Arc;

use naparnik_core::tool::ToolOutput;
use rmcp::service::{Peer, RoleClient, ServiceError};
use tokio::time::{Instant, sleep, timeout_at};

use crate::server::Server;
use crate::{McpServerState, model_text, text};

/// Why there is no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub(crate) model: String,
    pub(crate) screen: String,
    pub(crate) timed_out: bool,
}

impl From<(String, String)> for Failure {
    fn from((model, screen): (String, String)) -> Self {
        Self {
            model,
            screen,
            timed_out: false,
        }
    }
}

impl From<Failure> for ToolOutput {
    fn from(why: Failure) -> Self {
        let output = if why.timed_out {
            Self::timeout(why.model)
        } else {
            Self::error(why.model)
        };
        output.with_display(why.screen)
    }
}

impl Server {
    /// The answer to the request `make` sends. There is one deadline for all of it: the wait for a
    /// connection, a restart, the request and the one after a refused sign-in. Dropped, it cancels the
    /// request.
    pub(crate) async fn request<T, F>(
        self: &Arc<Self>,
        make: impl Fn(Peer<RoleClient>) -> F + Send + Sync,
    ) -> Result<T, Failure>
    where
        T: Send,
        F: Future<Output = Result<T, ServiceError>> + Send,
    {
        self.request_by(self.call_deadline(), make).await
    }

    /// When a call that begins now is over.
    pub(crate) fn call_deadline(&self) -> Instant {
        sleep(self.config.tool_timeout).deadline()
    }

    /// [`Self::request`] as a part of a call that is over at `over`.
    pub(crate) async fn request_by<T, F>(
        self: &Arc<Self>,
        over: Instant,
        make: impl Fn(Peer<RoleClient>) -> F + Send + Sync,
    ) -> Result<T, Failure>
    where
        T: Send,
        F: Future<Output = Result<T, ServiceError>> + Send,
    {
        let answer = timeout_at(over, self.request_signed_in(&make)).await;
        answer.unwrap_or_else(|_| Err(self.not_in_time()))
    }

    /// The time of a call is over.
    fn not_in_time(&self) -> Failure {
        let (name, secs) = (self.name(), self.config.tool_timeout.as_secs());
        Failure {
            model: model_text::call_timeout(name, secs),
            screen: text::no_answer(name, secs),
            timed_out: true,
        }
    }

    /// Connects a server that is not connected, as a call that is over at `over` does: what it offers is to
    /// be known before anything is asked of it.
    pub(crate) async fn connected_by(self: &Arc<Self>, over: Instant) -> Result<(), Failure> {
        if self.state() == McpServerState::Running {
            return Ok(());
        }
        let peer = timeout_at(over, self.peer()).await;
        peer.map_err(|_| self.not_in_time())??;
        Ok(())
    }

    async fn request_signed_in<T, F>(
        self: &Arc<Self>,
        make: &(impl Fn(Peer<RoleClient>) -> F + Send + Sync),
    ) -> Result<T, Failure>
    where
        T: Send,
        F: Future<Output = Result<T, ServiceError>> + Send,
    {
        // The second time with the sign-in stored now, if the server refused the one before.
        for _ in 0..2 {
            if let Some(answer) = self.request_once(make).await? {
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
        let error = match make(peer).await {
            Ok(answer) => return Ok(Some(answer)),
            Err(error) => error,
        };
        if self.lost_sign_in(&error, connection).await {
            return Ok(None);
        }
        if let Some(texts) = self.why_not_renewed(&error) {
            return Err(texts.into());
        }
        if let Some(texts) = self.why_lost().await {
            return Err(texts.into());
        }
        let why = self.said(&error);
        let model = format!("{} {}: {why}", model_text::SERVER, self.name());
        let screen = format!("{} {}: {why}", text::SERVER, self.name());
        Err((model, screen).into())
    }
}
