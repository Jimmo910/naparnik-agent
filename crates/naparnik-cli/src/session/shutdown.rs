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
        self.close_with_output(std::io::stderr(), replay).await
    }

    pub(crate) async fn close_with_output<T>(
        &mut self,
        err: impl std::io::Write,
        replay: impl FnOnce() -> T,
    ) -> T {
        let (result, timed_out) = finish_on_exit(
            &mut self.handle,
            &self.agents,
            &self.background,
            err,
            replay,
        )
        .await;
        finish_engine(&mut self.handle, timed_out).await;
        self.mcp.shutdown().await;
        result
    }
}

/// Print patch results as soon as the output is ready. The flag tells the session
/// whether it still has to join the engine.
pub(crate) async fn finish_on_exit<T>(
    handle: &mut EngineHandle,
    agents: &Agents,
    background: &Background,
    err: impl std::io::Write,
    replay: impl FnOnce() -> T,
) -> (T, bool) {
    let mut renderer = crate::render::Renderer::new(std::io::sink(), err);
    let show = |event: &Event| {
        let _ = renderer.event(event);
    };
    finish_output(handle, agents, background, show, replay).await
}

pub(crate) async fn finish<T>(
    handle: &mut EngineHandle,
    agents: &Agents,
    background: &Background,
    show: impl FnMut(&Event),
    replay: impl FnOnce() -> T,
) -> T {
    let (result, timed_out) = finish_output(handle, agents, background, show, replay).await;
    finish_engine(handle, timed_out).await;
    result
}

/// A task that finished within the output wait has already been joined.
async fn finish_engine(handle: &mut EngineHandle, timed_out: bool) {
    if timed_out {
        handle.task.abort();
        let _ = (&mut handle.task).await;
    }
}

/// Wait for both routes of a patch result. The engine forwards accepted events before
/// stopping. Once closing starts the patch task hands its result back here directly.
async fn finish_output<T>(
    handle: &mut EngineHandle,
    agents: &Agents,
    background: &Background,
    mut show: impl FnMut(&Event),
    replay: impl FnOnce() -> T,
) -> (T, bool) {
    let stop = async {
        let _ = handle.ops.send(Op::Shutdown);
        tokio::time::timeout(Duration::from_secs(5), &mut handle.task)
            .await
            .is_err()
    };
    // Close admission to new patches before asking the engine and background jobs to stop.
    let (late, timed_out, ()) = tokio::join!(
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
    (result, timed_out)
}

#[cfg(test)]
mod tests {
    use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder};
    use serde_json::json;

    use super::*;
    use crate::context::Context;
    use crate::session::{self, Mcp, Setup, Source};

    async fn at_permission_question() -> (tempfile::TempDir, MockServer, Session) {
        let server = MockServer::start();
        let id = "00000000-0000-4000-8000-000000000001";
        let created = json!({"uuid": id, "create_time": "2026-01-01T00:00:00Z"});
        server.expect_request(
            Expectation::post("/public/v1/conversations")
                .respond(MockResponse::json(200, &created)),
        );
        let messages = format!("/public/v1/conversations/{id}/messages");
        let args = json!({"path": "new.txt", "content": "line"}).to_string();
        let calls = [("c1", "write_file", args.as_str())];
        let reply = SseBuilder::new()
            .user_echo("u1", None)
            .assistant_start("a1", "u1")
            .assistant_final("a1", "u1", "", &calls, "tool_calls", None);
        server.expect_request(
            Expectation::post(&messages).respond(MockResponse::sse(reply.into_bytes())),
        );
        let echo = SseBuilder::new().tool_message("t1", "a1", "c1", "write_file", "rejected", None);
        server.expect_request(
            Expectation::post(&messages)
                .json_body_contains(json!({"role": "tool", "no_generate": true}))
                .respond(MockResponse::sse(echo.into_bytes()).delay(Duration::from_secs(30))),
        );

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let ctx = Context::fixture(&root, &server.url(), "fake-key-test").unwrap();
        let setup = Setup {
            mode: None,
            max_rounds: None,
            non_interactive: false,
            persist_rules: true,
            ignore_budget: false,
            prefetch_budget: false,
            yolo: false,
        };
        let source = Source::New { journal: true };
        let mut session = session::start(&ctx, setup, source, Mcp::Start)
            .await
            .unwrap();
        let input = Op::UserInput { text: "go".into() };
        session.handle.ops.send(input).unwrap();
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let event = session.handle.events.recv().await.unwrap();
                if matches!(event, Event::ApprovalRequested { .. }) {
                    break;
                }
                assert!(!matches!(event, Event::Error { .. }), "{event:?}");
            }
        })
        .await
        .unwrap();
        (tmp, server, session)
    }

    #[tokio::test]
    async fn leaving_at_a_permission_question_waits_for_the_engine_to_finish() {
        let (_tmp, server, mut session) = at_permission_question().await;
        session.leave(|_| {}).await;
        assert!(session.handle.task.is_finished());
        session.mcp.shutdown().await;
        server.verify();
    }

    #[tokio::test]
    async fn closing_saves_the_selected_mode_for_resume() {
        use naparnik_core::config::PermissionMode;
        use naparnik_core::session::read_journal;

        let (_tmp, server, mut session) = at_permission_question().await;
        let mode = PermissionMode::Plan;
        session.handle.ops.send(Op::Interrupt).unwrap();
        session.handle.ops.send(Op::SetMode { mode }).unwrap();
        session.close().await;
        server.verify();
        let journal = read_journal(session.journal_path.as_deref().unwrap()).unwrap();
        assert_eq!(journal.last_state.unwrap().mode, mode);
    }

    #[tokio::test]
    async fn closing_routes_pending_notices_to_the_dialogue_writer() {
        let (_tmp, server, mut session) = at_permission_question().await;
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        std::mem::swap(&mut events, &mut session.handle.events);
        tx.send(Event::Notice {
            message: "pending update".into(),
        })
        .unwrap();
        let mut output = Vec::new();
        session.close_with_output(&mut output, || ()).await;
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("pending update")
        );
        server.verify();
    }

    #[tokio::test]
    async fn closing_at_a_permission_question_waits_for_the_engine_to_finish() {
        let (_tmp, server, mut session) = at_permission_question().await;
        session.close().await;
        assert!(session.handle.task.is_finished());
        server.verify();
    }
}
