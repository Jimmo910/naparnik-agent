//! A request to a server that is no tool call (a resource, a prompt): with a restart after a crash and
//! the sign-in stored now, as for a call, all within the time of a call of its tools.

use std::sync::Arc;

use naparnik_core::tool::ToolOutput;
use rmcp::service::{Peer, RoleClient, ServiceError};
use tokio::time::{Instant, sleep, timeout_at};

use crate::offers::Offered;
use crate::server::Server;
use crate::{model_text, text};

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

/// A prompt command reports errors to the user only.
impl From<Failure> for String {
    fn from(why: Failure) -> Self {
        why.screen
    }
}

/// A request must use the lists of the connection it goes to.
pub(crate) struct Connection {
    pub(crate) peer: Peer<RoleClient>,
    pub(crate) id: usize,
    pub(crate) offered: Arc<Offered>,
}

impl Server {
    /// When a call that begins now is over.
    pub(crate) fn call_deadline(&self) -> Instant {
        sleep(self.config.tool_timeout).deadline()
    }

    /// One deadline for connecting, reading the list and sending the request. After a sign-in
    /// refusal prepare the request anew, since even the order of arguments may have changed.
    pub(crate) async fn request<T, E: From<Failure>>(
        &self,
        mut attempt: impl AsyncFnMut(Instant) -> Result<Option<T>, E>,
    ) -> Result<T, E> {
        let over = self.call_deadline();
        let send = async {
            for _ in 0..2 {
                if let Some(answer) = attempt(over).await? {
                    return Ok(answer);
                }
            }
            Err(Failure::from(self.down_texts()).into())
        };
        timeout_at(over, send)
            .await
            .unwrap_or_else(|_| Err(self.not_in_time().into()))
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

    /// Check the transport even if the server still looks running. While a list is being
    /// read its items belong to the previous connection, for display and completion only.
    pub(crate) async fn connected_by(
        self: &Arc<Self>,
        over: Instant,
        reading: impl Fn(&Offered) -> bool + Sync,
    ) -> Result<Connection, Failure> {
        loop {
            let peer = timeout_at(over, self.peer()).await;
            let (peer, id) = peer.map_err(|_| self.not_in_time())??;
            let ready = |now: &Offered| now.connection != Some(id) || !reading(now);
            self.lists_until(ready, over).await;
            let offered = self.offered();
            if offered.connection == Some(id) {
                return Ok(Connection { peer, id, offered });
            }
            // Another connection took its place while the list was being read.
        }
    }

    /// `None`: the server wants a sign-in, it did not take the request.
    pub(crate) async fn received<T>(
        &self,
        connection: usize,
        answer: Result<T, ServiceError>,
    ) -> Result<Option<T>, Failure> {
        let error = match answer {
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
