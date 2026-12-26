//! End of a dialogue, at program exit or when switching to another session.

use std::time::Duration;

use naparnik_core::background::Background;
use naparnik_core::engine::EngineHandle;
use naparnik_core::protocol::{Event, Op};

use super::{Agents, Session};

impl Session {
    /// Leave the old session on a switch. The next session reuses the MCP servers.
    pub async fn leave(&mut self, show: impl FnMut(&Event)) {
        finish(
            &mut self.handle,
            &self.agents,
            &self.background,
            show,
            || (),
        )
        .await;
    }

    /// Called after the terminal is restored, also when the event loop failed.
    pub async fn close(&mut self) {
        self.close_with_replay(|| ()).await;
    }

    /// Replay after the wait, before printing results, even on a failed terminal.
    pub async fn close_with_replay<T>(&mut self, replay: impl FnOnce() -> T) -> T {
        let result = finish_on_exit(
            &mut self.handle,
            &self.agents,
            &self.background,
            std::io::stderr(),
            replay,
        )
        .await;
        self.mcp.shutdown().await;
        result
    }
}

pub(crate) async fn finish_on_exit<T>(
    handle: &mut EngineHandle,
    agents: &Agents,
    background: &Background,
    err: impl std::io::Write,
    replay: impl FnOnce() -> T,
) -> T {
    let mut renderer = crate::render::Renderer::new(std::io::sink(), err);
    let show = |event: &Event| {
        let _ = renderer.event(event);
    };
    finish(handle, agents, background, show, replay).await
}

/// Wait for both routes of a patch result. The engine forwards accepted events before
/// stopping. Once closing starts the patch task hands its result back here directly.
pub(crate) async fn finish<T>(
    handle: &mut EngineHandle,
    agents: &Agents,
    background: &Background,
    mut show: impl FnMut(&Event),
    replay: impl FnOnce() -> T,
) -> T {
    let stop = async {
        let _ = handle.ops.send(Op::Shutdown);
        let _ = tokio::time::timeout(Duration::from_secs(5), &mut handle.task).await;
    };
    // Close admission to new patches before asking the engine and background jobs to stop.
    let (late, (), ()) = tokio::join!(
        biased;
        agents.settled(&mut show),
        stop,
        background.close(),
    );
    let result = replay();
    while let Ok(event) = handle.events.try_recv() {
        // All patches have settled. Only the reminder during the wait is still useful.
        if matches!(&event, Event::Notice { message } if message == crate::agents::PATCH_RUNNING) {
            continue;
        }
        if matches!(event, Event::Notice { .. } | Event::Warning { .. }) {
            show(&event);
        }
    }
    if let Some(event) = late {
        show(&event);
    }
    result
}
