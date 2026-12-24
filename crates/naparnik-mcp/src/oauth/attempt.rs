//! One way of the user through the browser: the metadata of the server, the client, the page, the
//! answer, the tokens.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use naparnik_core::proxy::ProxyChoice;
use reqwest::Url;
use rmcp::transport::AuthorizationManager;
use rmcp::transport::auth::{AuthorizationMetadata, AuthorizationRequest, AuthorizationSession};

use super::listener::{Answer, Listener};
use super::requests::{GuardedHttp, is_client_refused};
use super::store::{Registration, SignInStore};
use super::{Address, Records, allowed, failed, manager, server_text};
use crate::secrets::Secrets;
use crate::text;

/// How long the user has to sign in in the browser.
const SIGN_IN_LIMIT: Duration = Duration::from_secs(5 * 60);
/// The name the authorization server shows for the program.
const CLIENT_NAME: &str = "Naparnik Agent";

/// The id of this program at the authorization server.
struct Client {
    id: String,
    registration: Registration,
    /// The authorization server that registered it at an earlier sign-in.
    registered_at: Option<String>,
}

/// Why a sign-in did not come to its end.
struct Failure {
    why: String,
    /// The server does not know the client.
    client_refused: bool,
}

impl From<String> for Failure {
    fn from(why: String) -> Self {
        Self {
            why,
            client_refused: false,
        }
    }
}

/// Signs in to the server at `address`: `opened` gets the address for the browser, then this waits
/// for the browser to come back. The client that is stored with the last sign-in is used again; a new
/// one is registered when there is none or the server does not know it, and then `opened` may be called
/// a second time. The sign-in is stored only when all of it went well; dropping the future gives it up.
pub(crate) async fn sign_in(
    address: &Address,
    configured_id: Option<&str>,
    records: &Records,
    secrets: &Secrets,
    proxy: &Arc<ProxyChoice>,
    mut opened: impl FnMut(&str) + Send,
) -> Result<(), String> {
    let sign_in = SignIn {
        address,
        records,
        secrets,
        proxy,
    };
    let known = match configured_id {
        Some(id) => Some(Client {
            id: id.to_owned(),
            registration: Registration::default(),
            registered_at: None,
        }),
        None => sign_in.known_client(),
    };
    let reused = configured_id.is_none() && known.is_some();
    let end = match sign_in.attempt(known, &mut opened).await {
        Err(failure) if failure.client_refused && reused => {
            sign_in.attempt(None, &mut opened).await
        }
        end => end,
    };
    end.map_err(|failure| failure.why)
}

struct SignIn<'a> {
    address: &'a Address,
    records: &'a Records,
    secrets: &'a Secrets,
    proxy: &'a Arc<ProxyChoice>,
}

impl SignIn<'_> {
    /// The client of the stored sign-in, if it may be used again. A file that cannot be read has none:
    /// this sign-in replaces it.
    fn known_client(&self) -> Option<Client> {
        let record = self.records.load(self.address).ok()??;
        let registered_at = record.credentials.issuer?;
        (!record.registration.outdated).then_some(Client {
            id: record.credentials.client_id,
            registration: record.registration,
            registered_at: Some(registered_at),
        })
    }

    async fn attempt(
        &self,
        known: Option<Client>,
        opened: &mut (impl FnMut(&str) + Send),
    ) -> Result<(), Failure> {
        let http = GuardedHttp::new(&self.address.0, self.secrets.clone(), self.proxy)?;
        let http = Arc::new(http);
        let client_refused = http.client_refused();
        let mut manager = manager(self.address, http, self.secrets).await?;
        let found = manager.resolve_metadata().await;
        let found = found.map_err(|e| failed(&e, self.secrets))?;
        if !found.source.is_discovered() {
            return Err(text::NO_OAUTH.to_owned().into());
        }
        check_endpoints(&found.metadata, self.address)?;
        let known = known.filter(|client| is_of(client, &found.metadata));
        let can_register = found.metadata.registration_endpoint.is_some();
        manager.set_metadata(found.metadata);

        let before = known.as_ref().and_then(|c| c.registration.redirect.clone());
        let listener = Listener::bind(before.as_deref()).await;
        let listener = listener.map_err(|e| format!("{}: {e}", text::NO_LISTENER))?;
        let scopes = manager.select_initial_scopes(&[]).await;
        let reused = known.as_ref().is_some_and(|c| c.registered_at.is_some());
        let client = match known {
            Some(client) => client,
            None if !can_register => return Err(text::NEEDS_CLIENT_ID.to_owned().into()),
            None => {
                self.register(&mut manager, listener.redirect(), &scopes)
                    .await?
            }
        };
        if reused {
            // Until the server has shown that it knows the client: it may refuse it on a page of its own.
            self.records.outdate(self.address, true).await?;
        }
        let session = self.session(manager, client, &listener, scopes).await?;
        let (state, answer) = self.answer(&session, listener, opened).await?;
        let mut end = self.exchange(&session, &state, answer).await;
        if let Err(failure) = &mut end {
            failure.client_refused |= client_refused.load(Ordering::Relaxed);
            if reused && !failure.client_refused {
                self.records.outdate(self.address, false).await?;
            }
        }
        end
    }

    /// Registers this program at the authorization server, if that takes clients.
    async fn register(
        &self,
        manager: &mut AuthorizationManager,
        redirect: &str,
        scopes: &[String],
    ) -> Result<Client, String> {
        let scopes: Vec<&str> = scopes.iter().map(String::as_str).collect();
        let registered = manager
            .register_client(CLIENT_NAME, redirect, &scopes)
            .await;
        let registered = registered.map_err(|e| failed(&e, self.secrets))?;
        Ok(Client {
            id: registered.client_id,
            registration: Registration {
                client_secret: registered.client_secret,
                redirect: Some(redirect.to_owned()),
                outdated: false,
            },
            registered_at: None,
        })
    }

    async fn session(
        &self,
        mut manager: AuthorizationManager,
        client: Client,
        listener: &Listener,
        scopes: Vec<String>,
    ) -> Result<AuthorizationSession, String> {
        let mut request = AuthorizationRequest::new(listener.redirect())
            .with_preregistered_client(client.id)
            .with_initial_scope_selection()
            .with_scopes(scopes);
        if let Some(secret) = &client.registration.client_secret {
            request = request.with_client_secret(secret);
        }
        manager.set_credential_store(SignInStore {
            records: self.records.clone(),
            address: self.address.clone(),
            registration: client.registration,
            secrets: self.secrets.clone(),
        });
        let session = AuthorizationSession::new(manager, request).await;
        session.map_err(|(_, e)| failed(&e, self.secrets))
    }

    /// The browser's part: the state of this sign-in and the answer that came with it.
    async fn answer(
        &self,
        session: &AuthorizationSession,
        listener: Listener,
        opened: &mut (impl FnMut(&str) + Send),
    ) -> Result<(String, Answer), String> {
        let url = Url::parse(&session.auth_url);
        let url = url.map_err(|e| format!("{}: {e}", text::BAD_ADDRESS))?;
        let state = url.query_pairs().find(|(name, _)| name == "state");
        let state = state.map(|(_, value)| value.into_owned());
        let Some(state) = state.filter(|state| !state.is_empty()) else {
            return Err(text::SIGN_IN_FAILED.to_owned());
        };
        opened(&session.auth_url);
        let answer = tokio::time::timeout(SIGN_IN_LIMIT, listener.wait(&state)).await;
        let answer = answer.map_err(|_| text::sign_in_timeout(SIGN_IN_LIMIT.as_secs() / 60))?;
        Ok((state, answer))
    }

    /// The exchange of the code the browser has brought for the tokens, which are stored then.
    async fn exchange(
        &self,
        session: &AuthorizationSession,
        state: &str,
        answer: Answer,
    ) -> Result<(), Failure> {
        match answer {
            Answer::Refused { error, more } => {
                let why = server_text(&format!("{error}{more}"), self.secrets);
                Err(Failure {
                    why: format!("{}: {why}", text::REFUSED),
                    client_refused: is_client_refused(&error),
                })
            }
            Answer::Code { code, issuer } => {
                self.secrets.remember(vec![code.clone()]);
                let tokens = session.handle_callback_with_issuer(&code, state, issuer.as_deref());
                match tokens.await {
                    Ok(_) => Ok(()),
                    Err(e) => Err(failed(&e, self.secrets).into()),
                }
            }
        }
    }
}

/// Whether `client` is for the authorization server that `metadata` is of; one of the settings is for
/// any.
fn is_of(client: &Client, metadata: &AuthorizationMetadata) -> bool {
    let server = metadata.issuer.as_ref().unwrap_or(&metadata.token_endpoint);
    client.registered_at.as_ref().is_none_or(|at| at == server)
}

/// Every address the browser or the program would go to is safe to go to.
fn check_endpoints(metadata: &AuthorizationMetadata, address: &Address) -> Result<(), String> {
    let endpoints = [
        Some(&metadata.authorization_endpoint),
        Some(&metadata.token_endpoint),
        metadata.registration_endpoint.as_ref(),
    ];
    for endpoint in endpoints.into_iter().flatten() {
        if !Url::parse(endpoint).is_ok_and(|url| allowed(&url, &address.0)) {
            let shown = server_text(endpoint, &Secrets::default());
            return Err(text::unsafe_endpoint(&shown));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_endpoint_is_checked() {
        let check = |base: &str, authorize: &str, token: &str, register: Option<&str>| {
            let mut metadata = AuthorizationMetadata::default();
            metadata.authorization_endpoint = authorize.to_owned();
            metadata.token_endpoint = token.to_owned();
            metadata.registration_endpoint = register.map(str::to_owned);
            check_endpoints(&metadata, &Address::of(base).unwrap())
        };
        let (remote, local) = ("https://example.com/mcp", "http://127.0.0.1:1/mcp");
        let (good, plain) = ("https://example.org/x", "http://example.org/x");
        let here = "http://127.0.0.1:2/x";
        assert!(check(remote, good, good, Some(good)).is_ok());
        assert!(check(local, here, here, Some(here)).is_ok());
        for bad in [plain, here, "file:///etc/x", "javascript:alert(1)", ""] {
            assert!(check(remote, bad, good, None).is_err(), "{bad}");
            assert!(check(remote, good, bad, None).is_err(), "{bad}");
            assert!(check(remote, good, good, Some(bad)).is_err(), "{bad}");
        }
        assert!(check(local, plain, here, None).is_err());
    }
}
