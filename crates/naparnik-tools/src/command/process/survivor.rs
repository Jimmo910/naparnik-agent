//! A Windows command whose shell exited while the rest of the job is still running.

use naparnik_core::{protocol::Event, sandbox::CommandWatch, tool::ToolContext};
use tokio::sync::mpsc;

use super::{Finished, Guard, OnOutput, OutputBuffer};

pub(super) struct Survivor {
    guard: Guard,
    watch: Option<CommandWatch>,
}

impl Survivor {
    /// Join the current snapshot before the foreground watch finishes.
    pub(super) fn new(guard: Guard, ctx: Option<&ToolContext>) -> Self {
        let watch = ctx.map(|ctx| ctx.sandbox.command_starts());
        Self { guard, watch }
    }
}

impl Finished {
    /// After the shell's changes have been checked, mark the remaining work as
    /// background and keep the job handle until the last process exits (KillOnDrop).
    pub(in crate::command) fn keep_running(mut self, ctx: &ToolContext) -> Self {
        let Some(Survivor { mut guard, watch }) = self.survivor.take() else {
            return self;
        };
        guard.armed = false;
        let running = watch.as_ref().map(|_| ctx.sandbox.background_starts());
        let events = ctx.events.as_ref().map(|tx| tx.downgrade());
        tokio::spawn(async move {
            let _ = guard.child.wait().await;
            if let Some(notice) = watch.and_then(CommandWatch::finish)
                && let Some(tx) = events.and_then(|tx| tx.upgrade())
            {
                let _ = tx.send(Event::Warning {
                    message: notice.screen,
                });
            }
            drop(running);
        });
        self
    }
}

/// Close first so a child that keeps writing cannot extend the deadline.
pub(super) fn drain_queued(
    rx: &mut mpsc::Receiver<Vec<u8>>,
    output: &mut OutputBuffer,
    on_output: OnOutput<'_>,
) {
    rx.close();
    while let Ok(chunk) = rx.try_recv() {
        output.push(&chunk);
        on_output(&chunk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_deadline_keeps_queued_output_without_waiting_for_eof() {
        let (tx, mut rx) = mpsc::channel(2);
        tx.try_send(b"one".to_vec()).unwrap();
        tx.try_send(b"two".to_vec()).unwrap();
        let mut output = OutputBuffer::for_chars(100);
        let mut live = Vec::new();
        drain_queued(&mut rx, &mut output, &mut |chunk| {
            live.extend_from_slice(chunk)
        });
        assert_eq!(live, b"onetwo");
        assert_eq!(output.render(100, crate::command::output::decode), "onetwo");
        assert!(tx.is_closed());
    }
}
