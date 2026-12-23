#[cfg(unix)]
use tokio::signal::unix::{Signal, SignalKind, signal};

/// SIGTERM, and SIGHUP where asked for (Unix); never fires elsewhere.
pub(super) struct Terminate {
    #[cfg(unix)]
    terminate: Option<Signal>,
    #[cfg(unix)]
    hangup: Option<Signal>,
}

impl Terminate {
    pub(super) fn new() -> Self {
        Self {
            #[cfg(unix)]
            terminate: signal(SignalKind::terminate()).ok(),
            #[cfg(unix)]
            hangup: None,
        }
    }

    /// Also when the terminal goes: the session must stop its background commands, which are not in
    /// the terminal's session and would live on.
    pub(super) fn or_hangup() -> Self {
        Self {
            #[cfg(unix)]
            hangup: signal(SignalKind::hangup()).ok(),
            ..Self::new()
        }
    }

    pub(super) async fn recv(&mut self) {
        #[cfg(unix)]
        {
            tokio::select! {
                () = next(&mut self.terminate) => {}
                () = next(&mut self.hangup) => {}
            }
        }
        #[cfg(not(unix))]
        std::future::pending::<()>().await;
    }
}

#[cfg(unix)]
async fn next(signal: &mut Option<Signal>) {
    match signal {
        Some(signal) => {
            signal.recv().await;
        }
        None => std::future::pending().await,
    }
}
