//! Interrupts and termination of a session.

use std::time::Duration;

use naparnik_core::protocol::Op;
use tokio::sync::mpsc::UnboundedSender;

/// Before process exit, let the engine drop the running tool and its process guard.
/// A slow service must not hold up exit indefinitely while the engine closes pending calls.
pub async fn stop_engine(ops: &UnboundedSender<Op>) {
    let _ = ops.send(Op::Shutdown);
    let _ = tokio::time::timeout(Duration::from_secs(4), ops.closed()).await;
}

/// Presses of Ctrl+C (SIGINT on Unix, CTRL_C_EVENT on Windows).
pub struct Interrupts {
    #[cfg(unix)]
    inner: tokio::signal::unix::Signal,
    #[cfg(windows)]
    inner: tokio::signal::windows::CtrlC,
    presses: u32,
}

impl Interrupts {
    /// Installs the handler (needs the tokio runtime).
    pub fn new() -> std::io::Result<Self> {
        #[cfg(unix)]
        let inner = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
        #[cfg(windows)]
        let inner = tokio::signal::windows::ctrl_c()?;
        Ok(Self { inner, presses: 0 })
    }

    /// How many presses [`Self::next`] has given.
    pub fn presses(&self) -> u32 {
        self.presses
    }

    /// Waits for the next press. Never returns if the handler went away.
    pub async fn next(&mut self) {
        if self.inner.recv().await.is_none() {
            std::future::pending::<()>().await;
        }
        self.presses += 1;
    }
}

/// Whether Ctrl+C is or has been pressed: a press `since` has given counts too. Without `since`: from the
/// first poll on.
pub async fn pressed(since: Option<Interrupts>) {
    match since.map_or_else(Interrupts::new, Ok) {
        Ok(interrupts) if interrupts.presses() > 0 => {}
        Ok(mut interrupts) => interrupts.next().await,
        Err(_) => std::future::pending().await,
    }
}

/// Waits for SIGTERM or SIGHUP and gives the exit code a shell shows for it; elsewhere never returns.
pub async fn terminated() -> i32 {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let kinds = [SignalKind::terminate(), SignalKind::hangup()];
        if let [Ok(mut terminate), Ok(mut hangup)] = kinds.map(signal) {
            let kind = tokio::select! {
                _ = terminate.recv() => SignalKind::terminate(),
                _ = hangup.recv() => SignalKind::hangup(),
            };
            return 128 + kind.as_raw_value();
        }
    }
    std::future::pending().await
}
