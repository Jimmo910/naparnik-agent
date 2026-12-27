//! A manual compaction queued while the session starts.

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use common::{Harness, budget, config, policy};
use naparnik_core::config::{HookEvent, PermissionMode};
use naparnik_core::engine::{Engine, ResumeState};
use naparnik_core::hooks::{HookAnswer, HookCall, HookRunner};
use naparnik_core::protocol::{Event, Op};
use naparnik_core::session::SessionState;
use naparnik_core::tool::{ToolContext, ToolRegistry};
use naparnik_testkit::{BackendCall, ScriptedBackend, SseBuilder};

struct PendingStart;

#[async_trait]
impl HookRunner for PendingStart {
    fn wants(&self, event: HookEvent, _: Option<&str>) -> bool {
        event == HookEvent::SessionStart
    }

    async fn run(&self, _: HookCall, ctx: &ToolContext) -> HookAnswer {
        ctx.emit(Event::Notice {
            message: "starting".into(),
        });
        std::future::pending().await
    }
}

#[tokio::test]
async fn interrupting_start_cancels_each_queued_compaction_and_keeps_user_input() {
    let script = ScriptedBackend::new();
    let reply = SseBuilder::new()
        .user_echo("u2", Some("a1"))
        .assistant_start("a2", "u2")
        .assistant_final("a2", "u2", "done", &[], "stop", None);
    script
        .expect_get_conversation(Ok(()))
        .expect_send(reply)
        .always_budget(Ok(budget()));
    let mut config = config();
    config.hooks = Some(Arc::new(PendingStart));
    config.resume = ResumeState::from_state(&SessionState {
        conversation_uuid: Some("conv-1".into()),
        leaf_uuid: Some("a1".into()),
        pending_calls: Vec::new(),
        unconfirmed_calls: Vec::new(),
        preamble_due: false,
        mode: PermissionMode::Ask,
        title: None,
        extra_dirs: Vec::new(),
    });
    let tools = ToolRegistry::new();
    let engine = Engine::spawn(
        script.shared(),
        tools.clone(),
        policy(PermissionMode::Ask),
        config,
    );
    let mut h = Harness {
        script,
        engine,
        tools,
    };
    assert!(matches!(
        h.next().await,
        Event::SessionStarted {
            conversation_uuid: Some(_),
            ..
        }
    ));
    assert!(matches!(h.next().await, Event::Notice { message } if message == "starting"));

    h.send(Op::Compact {
        instruction: "first".into(),
    });
    h.input("continue");
    h.send(Op::Compact {
        instruction: "second".into(),
    });
    h.send(Op::Interrupt);

    for _ in 0..2 {
        let event = h.next().await;
        assert!(event.ends_compact(), "{event:?}");
        assert!(
            matches!(event, Event::Warning { message } if message == "сжатие диалога прервано")
        );
    }
    assert_eq!(h.next().await, Event::TurnStarted);
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    let calls = h.script.calls();
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, BackendCall::Compact { .. }))
    );
    h.finish().await;
}
