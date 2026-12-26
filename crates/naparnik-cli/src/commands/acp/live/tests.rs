//! A cancel that the engine reads before the turn it is for.

#![cfg(test)]

use naparnik_core::protocol::ApprovalKind;
use tokio::sync::mpsc::unbounded_channel;

use super::*;

#[tokio::test]
async fn a_turn_that_begins_after_its_cancel_is_stopped_and_gets_no_consent() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("project")).unwrap();
    let ctx = Context::fixture(&root, "https://example.invalid", "fake-key-acp").unwrap();
    let source = Source::New { journal: false };
    let session = session::start(&ctx, SETUP, source, Mcp::Start)
        .await
        .unwrap();
    let (out, mut written) = unbounded_channel();
    let mut live = Live::new(Rc::new(Peer::new(out)), ctx, session);
    // The commands are told again only when there are others.
    live.tell_commands();
    live.tell_commands();
    assert!(written.try_recv().is_ok() && written.try_recv().is_err());
    live.told = Some(json!([]));
    live.tell_commands();
    assert!(written.try_recv().is_ok());
    // The test takes the ops instead of the engine.
    let (ops, mut sent) = unbounded_channel();
    live.session.handle.ops = ops;
    live.turn = Some(Turn {
        request: json!(3),
        cancelled: true,
        compacting: false,
    });

    live.event(Event::TurnStarted);
    assert_eq!(sent.try_recv().unwrap(), Op::Interrupt);
    live.event(Event::ApprovalRequested {
        request_id: 7,
        call_id: None,
        kind: ApprovalKind::Tool,
        summary: "make".into(),
        risk: None,
        reason: None,
        preview: None,
        agent: None,
        reads_outside: Vec::new(),
        always: None,
    });
    let refusal = Op::Approval {
        request_id: 7,
        decision: Decision::Deny { comment: None },
    };
    assert_eq!(sent.try_recv().unwrap(), refusal);
    assert!(live.asked.is_none());
    live.finish(std::io::sink()).await;
}

#[tokio::test]
async fn closing_between_turns_logs_only_the_undelivered_patch_warning() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("project")).unwrap();
    let ctx = Context::fixture(&root, "https://example.invalid", "fake-key-acp").unwrap();
    let session = session::start(&ctx, SETUP, Source::New { journal: false }, Mcp::Start)
        .await
        .unwrap();
    let (out, _written) = unbounded_channel();
    let mut live = Live::new(Rc::new(Peer::new(out)), ctx, session);
    live.turn = Some(Turn {
        request: json!(1),
        cancelled: true,
        compacting: false,
    });
    live.note("already sent".into());
    live.event(Event::TurnInterrupted);
    live.event(Event::Warning {
        message: "патч agent-1 применён не полностью\x1b[31m".into(),
    });
    let mut log = Vec::new();
    live.finish(&mut log).await;
    let logged = String::from_utf8(log).unwrap();
    assert_eq!(
        logged
            .matches("Предупреждение: патч agent-1 применён не полностью")
            .count(),
        1
    );
    assert!(!logged.contains("already sent"));
    assert!(!logged.contains('\x1b'));
}
