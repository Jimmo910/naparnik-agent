//! Signing in to a server and out of it, as the user asks for it by the server's name. For one address
//! this is done one at a time, whatever the servers there are called: a logout ends a sign-in that waits
//! for the browser. Other programs are kept out by the lock of the stored sign-in only.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use naparnik_core::config::McpTransport;
use tokio::sync::OwnedMutexGuard;
use tokio_util::sync::CancellationToken;

use crate::oauth::{Address, Records};
use crate::server::Server;
use crate::{McpManager, start_failed, text};

/// A sign-in that is stored, and what came of the server after it.
#[derive(Debug)]
pub struct SignedIn {
    /// The number of its tools, which the running session has now; or why it is not connected.
    pub connected: Result<usize, String>,
    /// About the tools left out, and the other servers at the same address.
    pub warnings: Vec<String>,
}

/// What a logout did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignedOut {
    /// It removed the stored sign-in and disconnected the servers that used it.
    Removed,
    /// The stored sign-in was gone already; the servers that still used it are disconnected.
    Disconnected,
    /// Nobody was signed in.
    NothingToDo,
}

/// Why nobody is signed in now who was not before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInError {
    /// The caller gave it up.
    Cancelled,
    /// A text for the user without the name of the server.
    Failed(String),
}

impl From<&str> for SignInError {
    fn from(why: &str) -> Self {
        Self::Failed(why.to_owned())
    }
}

impl From<String> for SignInError {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

/// The order of the sign-ins and logouts, by address.
#[derive(Default)]
pub(crate) struct Turns(Mutex<HashMap<String, Arc<Turn>>>);

#[derive(Default)]
struct Turn {
    order: Arc<tokio::sync::Mutex<()>>,
    /// Ends the sign-in under way.
    stop: Mutex<Option<CancellationToken>>,
}

impl Turns {
    fn of(&self, address: &Address) -> Arc<Turn> {
        let mut turns = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(turns.entry(address.as_str().to_owned()).or_default())
    }
}

impl Turn {
    fn stop(&self) -> MutexGuard<'_, Option<CancellationToken>> {
        self.stop.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The turn of a sign-in, after a logout under way; `None`: there is a sign-in already.
    async fn sign_in(self: Arc<Self>) -> Option<SignInTurn> {
        let stopped = CancellationToken::new();
        {
            let mut stop = self.stop();
            if stop.is_some() {
                return None;
            }
            *stop = Some(stopped.clone());
        }
        let order = Arc::clone(&self.order);
        let mut turn = SignInTurn {
            turn: self,
            stopped,
            order: None,
        };
        turn.order = Some(order.lock_owned().await);
        Some(turn)
    }

    /// The turn of a logout: ends a sign-in under way first.
    async fn sign_out(&self) -> OwnedMutexGuard<()> {
        if let Some(stop) = &*self.stop() {
            stop.cancel();
        }
        Arc::clone(&self.order).lock_owned().await
    }
}

/// While it lives, a sign-in is under way.
struct SignInTurn {
    turn: Arc<Turn>,
    stopped: CancellationToken,
    order: Option<OwnedMutexGuard<()>>,
}

impl Drop for SignInTurn {
    fn drop(&mut self) {
        *self.turn.stop() = None;
        // Only then the next one.
        self.order = None;
    }
}

/// The address of `server` and the store of its sign-in.
fn target(server: &Server) -> Result<(Address, &Records), String> {
    let McpTransport::Http { url, .. } = &server.config.transport else {
        return Err(text::SIGN_IN_ONLY_HTTP.to_owned());
    };
    let records = server.records().ok_or(text::SIGN_IN_NOWHERE)?;
    Ok((Address::of(url)?, records))
}

impl McpManager {
    fn named(&self, name: &str) -> Result<&Arc<Server>, String> {
        let server = self.servers.iter().find(|server| server.name() == name);
        server.ok_or_else(|| text::NO_SUCH_SERVER.to_owned())
    }

    /// The servers that use the sign-in for `address`.
    fn servers_at(&self, address: &Address) -> impl Iterator<Item = &Arc<Server>> {
        self.servers.iter().filter(move |server| {
            !server.held_back() && server.sign_in_address().as_ref() == Some(address)
        })
    }

    /// Signs the user in to the server `name` and connects the servers at its address. `opened` gets the
    /// address to open in the browser (a second one if the authorization server has forgotten this
    /// program); then this waits for the browser. When `cancel` ends, or this future is dropped, the
    /// sign-in is given up. If it is stored by then, it stays, and only the connection is given up: the
    /// next call or [`Self::pick_up_sign_ins`] connects, as after a connection that failed.
    pub async fn sign_in(
        &self,
        name: &str,
        opened: impl FnMut(&str) + Send,
        cancel: impl Future<Output = ()> + Send,
    ) -> Result<SignedIn, SignInError> {
        let server = self.named(name)?;
        if server.held_back() {
            let state = server.state().describe();
            return Err(format!("{}: {state}", text::SIGN_IN_NOT_ALLOWED).into());
        }
        let (address, records) = target(server)?;
        if server.has_own_key() {
            return Err(text::SIGN_IN_OWN_KEY.into());
        }
        let turn = self.turns.of(&address).sign_in().await;
        let turn = turn.ok_or(text::SIGN_IN_RUNS)?;
        let given_up = async {
            tokio::select! {
                () = cancel => SignInError::Cancelled,
                () = turn.stopped.cancelled() => text::SIGN_IN_ENDED_BY_LOGOUT.into(),
            }
        };
        let mut given_up = std::pin::pin!(given_up);
        tokio::select! {
            end = server.sign_in(&address, records, opened) => end?,
            why = &mut given_up => return Err(why),
        }
        // The sign-in is stored.
        tokio::select! {
            signed_in = self.connect_at(&address, name) => Ok(signed_in),
            _ = &mut given_up => Ok(SignedIn {
                connected: Err(text::CONNECT_GIVEN_UP.to_owned()),
                warnings: Vec::new(),
            }),
        }
    }

    /// Connects the servers at `address` with the new sign-in, the one with this `name` first.
    async fn connect_at(&self, address: &Address, name: &str) -> SignedIn {
        let mut servers: Vec<_> = self.servers_at(address).collect();
        servers.sort_by_key(|server| server.name() != name);
        let mut signed_in = SignedIn {
            connected: Err(text::NO_SUCH_SERVER.to_owned()),
            warnings: Vec::new(),
        };
        for server in servers {
            let end = server.reconnect().await;
            let end = end.map(|warnings| signed_in.warnings.extend(warnings));
            if server.name() == name {
                signed_in.connected = end.map(|()| self.tools.of(name).len());
            } else if let Err(error) = end {
                signed_in.warnings.push(start_failed(server, &error));
            }
        }
        signed_in
    }

    /// Forgets the sign-in to the server `name` and disconnects the servers at its address, also when
    /// another program has removed it before. A sign-in under way is ended first. The authorization server
    /// is not told: `rmcp` has no revocation.
    pub async fn sign_out(&self, name: &str) -> Result<SignedOut, String> {
        let (address, records) = target(self.named(name)?)?;
        let turn = self.turns.of(&address);
        let _order = turn.sign_out().await;
        if records.remove(&address).await? {
            for server in self.servers_at(&address) {
                server.signed_out().await;
            }
            return Ok(SignedOut::Removed);
        }
        let mut end = SignedOut::NothingToDo;
        for server in self.servers_at(&address) {
            if server.drop_removed_sign_in().await {
                end = SignedOut::Disconnected;
            }
        }
        Ok(end)
    }

    /// Connects the servers that wait for a sign-in the user has made elsewhere meanwhile (`naparnik mcp
    /// login`, another session), and those whose connection after a sign-in was given up or failed; all at
    /// once. Disconnects those whose sign-in was removed elsewhere. Dropped, it gives the connections up,
    /// and the next call or this connects.
    pub async fn pick_up_sign_ins(&self) {
        let mut connections = tokio::task::JoinSet::new();
        for server in &self.servers {
            let server = Arc::clone(server);
            connections.spawn(async move { server.pick_up().await });
        }
        while connections.join_next().await.is_some() {}
    }
}
