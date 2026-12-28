//! Interrupts and termination of a session.

use std::time::Duration;

use naparnik_core::protocol::Op;
use tokio::sync::mpsc::UnboundedSender;

pub const STOP_TIMEOUT: Duration = Duration::from_secs(4);

/// Before process exit, let the engine drop the running tool and its process guard.
/// A slow service must not hold up exit indefinitely while the engine closes pending calls.
pub async fn stop_engine(ops: &UnboundedSender<Op>) {
    let _ = ops.send(Op::Shutdown);
    let _ = tokio::time::timeout(STOP_TIMEOUT, ops.closed()).await;
}

/// Presses of Ctrl+C (SIGINT on Unix, CTRL_C_EVENT on Windows).
pub struct Interrupts {
    #[cfg(unix)]
    inner: tokio::signal::unix::Signal,
    #[cfg(windows)]
    inner: tokio::signal::windows::CtrlC,
    keyboard: Option<tokio::sync::mpsc::UnboundedReceiver<()>>,
    presses: u32,
}

impl Interrupts {
    /// Installs the handler (needs the tokio runtime).
    pub fn new() -> std::io::Result<Self> {
        #[cfg(unix)]
        let inner = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
        #[cfg(windows)]
        let inner = tokio::signal::windows::ctrl_c()?;
        Ok(Self {
            inner,
            keyboard: None,
            presses: 0,
        })
    }

    /// In raw input mode Ctrl+C is a key. External signals still arrive independently.
    pub fn keyboard(&mut self) -> UnboundedSender<()> {
        let (send, receive) = tokio::sync::mpsc::unbounded_channel();
        self.keyboard = Some(receive);
        send
    }

    /// How many presses [`Self::next`] has given.
    pub fn presses(&self) -> u32 {
        self.presses
    }

    /// Waits for the next press. Never returns if the handler went away.
    pub async fn next(&mut self) {
        let key = async {
            if let Some(keys) = &mut self.keyboard {
                return keys.recv().await;
            }
            std::future::pending().await
        };
        tokio::select! {
            Some(()) = self.inner.recv() => {}
            Some(()) = key => {}
            else => std::future::pending::<()>().await,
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

/// An ignored signal stays ignored across exec, a caught one goes back to the default.
/// Ask a child before installing a handler: the shell signals only itself. Listen only
/// if that signal actually ended it, so even a failed probe cannot undo `nohup`.
#[cfg(unix)]
fn listen(kind: tokio::signal::unix::SignalKind, probe: &str) -> impl Future<Output = i32> {
    use std::os::unix::process::ExitStatusExt as _;
    use std::process::{Command, Stdio};

    let number = kind.as_raw_value();
    let status = Command::new("/bin/sh")
        .env_clear()
        .args(["-c", probe])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let listener = if status.is_ok_and(|status| status.signal() == Some(number)) {
        tokio::signal::unix::signal(kind).ok()
    } else {
        None
    };
    async move {
        if let Some(mut signal) = listener
            && signal.recv().await.is_some()
        {
            return 128 + number;
        }
        std::future::pending().await
    }
}

/// Subscribe now, before the caller can block on output. Each signal is independent.
#[cfg(unix)]
pub fn terminated() -> impl Future<Output = i32> {
    use tokio::signal::unix::SignalKind;
    let term = listen(SignalKind::terminate(), "kill -TERM $$; exit 7");
    let hup = listen(SignalKind::hangup(), "kill -HUP $$; exit 7");
    async move {
        tokio::select! {
            code = term => code,
            code = hup => code,
        }
    }
}

#[cfg(not(unix))]
pub async fn terminated() -> i32 {
    std::future::pending().await
}
