//! The end of the program while MCP servers start or run. The servers may be cut off, a renewal of a
//! sign-in may not: the authorization server may have replaced the refresh token already, and the
//! answer with the new one is the only way to go on without the user.
//!
//! `main` lets the renewals end ([`last_renewals`]) after every command, whatever its result, also a
//! panic. What ends the program elsewhere (`std::process::exit`) while servers may run has to do the
//! same.

use std::pin::Pin;
use std::task::{Context, Poll};

use naparnik_mcp::Renewals;
use tokio::task::{JoinError, JoinHandle};

/// A start of servers on a task of its own. Dropped, it ends there: no server is started any more, and
/// those that have started are stopped with their processes.
pub struct Starting<T>(JoinHandle<T>);

impl<T: Send + 'static> Starting<T> {
    pub(super) fn of(start: impl Future<Output = T> + Send + 'static) -> Self {
        Self(tokio::spawn(start))
    }
}

impl<T> Future for Starting<T> {
    type Output = Result<T, JoinError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0).poll(cx)
    }
}

impl<T> Drop for Starting<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Lets the renewals under way store their tokens before the program ends, for a few seconds at most
/// ([`Renewals::ended`]). `false`: `interrupted` came first. It is not polled if there are none.
pub async fn last_renewals(renewals: &Renewals, interrupted: impl Future<Output = ()>) -> bool {
    tokio::select! {
        biased;
        () = renewals.ended() => true,
        () = interrupted => false,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::future::pending;
    use std::sync::Arc;
    use std::time::Duration;

    use naparnik_mcp::McpServerState;
    use naparnik_testkit::oauth::{OAuthMcpServer, OAuthScript, Refresh, browse};
    use tokio::sync::oneshot;

    use super::*;
    use crate::context::Context;
    use crate::session::{self, Mcp, Setup, Source};

    const SETUP: Setup = Setup {
        mode: None,
        max_rounds: None,
        non_interactive: true,
        persist_rules: false,
        ignore_budget: true,
        prefetch_budget: false,
        yolo: false,
    };

    /// A server the user is signed in to, whose token is over; the tokens are replaced at the next
    /// request, but the answer with the new ones is held back.
    struct Place {
        ctx: Context,
        site: OAuthMcpServer,
        _dir: tempfile::TempDir,
    }

    impl Place {
        async fn new() -> Arc<Self> {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let mut ctx = Context::fixture(&root, "https://example.invalid", "fake-key").unwrap();
            let site = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
            let user = ctx.dirs.user_config_file();
            std::fs::create_dir_all(user.parent().unwrap()).unwrap();
            let settings = format!("[mcp_servers.t]\nurl = \"{}\"\n", site.url);
            std::fs::write(&user, settings).unwrap();
            ctx.reload().unwrap();
            let terminal = crate::mcp::spawn(&ctx).await.unwrap();
            let opened = |address: &str| {
                let address = address.to_owned();
                drop(tokio::spawn(async move { browse(&address).await }));
            };
            let signed_in = terminal.sign_in("t", opened, pending()).await;
            assert!(signed_in.unwrap().connected.is_ok());
            terminal.shutdown().await;
            site.expire_access();
            site.script(|script| script.refresh = Refresh::HeldBack);
            Arc::new(Self {
                ctx,
                site,
                _dir: dir,
            })
        }

        fn count(&self, line: &str) -> usize {
            let lines = self.site.log.lines();
            lines.iter().filter(|logged| *logged == line).count()
        }

        /// The program on a runtime of its own, as `main` has one: it is interrupted during the start of a
        /// session, when the authorization server has replaced the tokens. What `last_renewals` gives with
        /// `again` as the next interrupt.
        async fn interrupted_start(
            self: &Arc<Self>,
            again: impl Future<Output = ()> + Send + 'static,
        ) -> bool {
            let place = Arc::clone(self);
            let program = move || {
                let runtime = tokio::runtime::Runtime::new().unwrap();
                runtime.block_on(async {
                    let new = Source::New { journal: false };
                    let renewed = async {
                        while place.count("token refresh_token") == 0 {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    };
                    tokio::select! {
                        _ = session::start(&place.ctx, SETUP, new, Mcp::Start) => panic!("started"),
                        () = renewed => {}
                    }
                });
                let ended = runtime.block_on(last_renewals(&place.ctx.renewals, again));
                runtime.shutdown_timeout(Duration::from_millis(500));
                ended
            };
            tokio::task::spawn_blocking(program).await.unwrap()
        }
    }

    /// A renewal already under way when exec ends. Keep the server and its directory
    /// alive until the caller has released the reply and checked the result.
    pub(crate) async fn held_renewal() -> anyhow::Result<(Renewals, impl Fn())> {
        let place = Place::new().await;
        let start = crate::mcp::spawn_for_exec(&place.ctx);
        tokio::time::timeout(Duration::from_secs(10), async {
            while place.count("token refresh_token") == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        drop(start);
        Ok((place.ctx.renewals.clone(), move || {
            place
                .site
                .script(|script| script.refresh = Refresh::Normally);
        }))
    }

    /// The program is interrupted while its servers start: the renewal that has begun is stored, and the
    /// next start needs no sign-in.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_interrupted_start_stores_a_renewal_under_way() {
        let place = Place::new().await;
        let waited_for = Arc::clone(&place);
        // Polled only if the end waits: then the server answers.
        let again = async move {
            let site = &waited_for.site;
            site.script(|script| script.refresh = Refresh::Normally);
            pending().await
        };
        assert!(place.interrupted_start(again).await);
        place
            .site
            .script(|script| script.refresh = Refresh::Normally);
        let next = crate::mcp::spawn(&place.ctx).await.unwrap();
        assert_eq!(next.status()[0].state, McpServerState::Running);
        assert_eq!(place.count("token refresh_token"), 1);
        assert_eq!(place.count("token given up"), 0);
        next.shutdown().await;
    }

    /// The next interrupt ends the wait at once, though the server does not answer.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_interrupt_does_not_wait() {
        let place = Place::new().await;
        assert!(!place.interrupted_start(std::future::ready(())).await);
    }

    /// A start that is given up ends, with what it holds: nothing goes on behind the wait for a renewal.
    #[tokio::test]
    async fn a_start_that_is_dropped_ends() {
        let (held, dropped) = oneshot::channel::<()>();
        let (begun, begins) = oneshot::channel();
        let start = Starting::of(async move {
            let _held = held;
            begun.send(()).unwrap();
            pending::<()>().await;
        });
        begins.await.unwrap();
        drop(start);
        let ended = tokio::time::timeout(Duration::from_secs(20), dropped).await;
        assert!(ended.unwrap().is_err());
    }
}
