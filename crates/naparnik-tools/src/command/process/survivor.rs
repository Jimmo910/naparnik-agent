//! A Windows command whose shell exited while the rest of the job is still running.

use naparnik_core::{protocol::Event, tool::ToolContext};
use tokio::sync::mpsc;

use super::{Guard, OnOutput, OutputBuffer};

impl Guard {
    /// Closing the last handle would terminate a live job (KillOnDrop), even if we
    /// disarmed the guard. Keep it until the last process exits or the runtime ends.
    pub(super) fn keep_running(mut self, ctx: Option<&ToolContext>) {
        self.armed = false;
        // Join the current snapshot before the foreground watch finishes. The
        // background flag alone marks concurrent changes but takes no final snapshot.
        let watches = ctx.map(|ctx| {
            (
                ctx.sandbox.background_starts(),
                ctx.sandbox.command_starts(),
            )
        });
        let events = ctx
            .and_then(|ctx| ctx.events.as_ref())
            .map(|tx| tx.downgrade());
        tokio::spawn(async move {
            let _ = self.child.wait().await;
            if let Some((_running, watch)) = watches
                && let Some(notice) = watch.finish()
                && let Some(tx) = events.and_then(|tx| tx.upgrade())
            {
                let _ = tx.send(Event::Warning {
                    message: notice.screen,
                });
            }
        });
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
