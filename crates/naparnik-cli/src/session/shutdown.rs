//! End of a dialogue, at program exit or when switching to another session.

use std::time::Duration;

use naparnik_core::background::Background;
use naparnik_core::engine::EngineHandle;
use naparnik_core::protocol::{Event, Op};

use super::{Agents, Session};

impl Session {
    /// Leave the old session on a switch. The next session reuses the MCP servers.
    pub async fn leave(&mut self, show: impl FnMut(&Event)) {
        finish(&mut self.handle, &self.agents, &self.background, show).await;
    }

    /// Called after the terminal is restored, also when the event loop failed.
    pub async fn close(&mut self) {
        finish_on_exit(
            &mut self.handle,
            &self.agents,
            &self.background,
            std::io::stderr(),
        )
        .await;
        self.mcp.shutdown().await;
    }
}

pub(crate) async fn finish_on_exit(
    handle: &mut EngineHandle,
    agents: &Agents,
    background: &Background,
    err: impl std::io::Write,
) {
    let mut renderer = crate::render::Renderer::new(std::io::sink(), err);
    finish(handle, agents, background, |event| {
        let _ = renderer.event(event);
    })
    .await;
}

/// Wait for both routes of a patch result. The engine forwards accepted events before
/// stopping. Once closing starts the patch task hands its result back here directly.
pub(crate) async fn finish(
    handle: &mut EngineHandle,
    agents: &Agents,
    background: &Background,
    mut show: impl FnMut(&Event),
) {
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
    while let Ok(event) = handle.events.try_recv() {
        if matches!(event, Event::Notice { .. } | Event::Warning { .. }) {
            show(&event);
        }
    }
    if let Some(event) = late {
        show(&event);
    }
}
