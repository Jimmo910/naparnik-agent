//! `/rename`: the user's title goes with the conversation and into the journal, and the model's
//! `RenameChat` cannot replace it, also after a resume.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{Harness, budget, config, policy, registry, result, tool_msg};
use naparnik_api::ToolStatus;
use naparnik_core::config::PermissionMode;
use naparnik_core::engine::ResumeState;
use naparnik_core::protocol::{Event, Op};
use naparnik_core::session::{JournalWriter, SessionMeta, list_sessions, read_journal};
use naparnik_testkit::{BackendCall, ScriptedBackend, SseBuilder};

const REFUSED: &str = "The user named this conversation. Do not rename it.";

#[tokio::test]
async fn the_users_title_is_sent_and_rename_chat_is_refused() {
    let calls = [("s1", "RenameChat", r#"{"title":"От модели"}"#)];
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(
            SseBuilder::new()
                .user_echo("u1", None)
                .assistant_start("a1", "u1")
                .assistant_final("a1", "u1", "", &calls, "tool_calls", None),
        )
        .expect_send(SseBuilder::answer("u2", "a2", "Готово."))
        .always_budget(Ok(budget()));
    let data = tempfile::tempdir().unwrap();
    let meta = SessionMeta::new(
        common::ROOT.into(),
        common::ROOT.into(),
        "http://test".to_owned(),
    );
    let mut config = config();
    config.journal = Some(Box::new(JournalWriter::create(data.path(), &meta).unwrap()));
    let mut h = Harness::start(
        script,
        registry(Vec::new()),
        policy(PermissionMode::Ask),
        config,
    )
    .await;
    h.send(Op::Rename {
        title: "Моё".into(),
    });
    h.input("переименуй");
    let events = h.turn().await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Notice { message } if message.contains("Моё"))),
        "{events:?}"
    );
    assert!(
        matches!(
            events.last(),
            Some(Event::TurnCompleted {
                denied_calls: 0,
                ..
            })
        ),
        "{events:?}"
    );
    assert!(
        h.script.calls().iter().any(|call| matches!(
            call,
            BackendCall::CreateConversation { params } if params.title.as_deref() == Some("Моё")
        )),
        "{:?}",
        h.script.calls()
    );
    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![result("s1", ToolStatus::Rejected, Some(REFUSED))]
        )
    );
    h.finish().await;
    let saved = list_sessions(data.path())[0].clone();
    assert_eq!(saved.title(), Some("Моё"));
    let journal = read_journal(&saved.path).unwrap();
    let resumed = ResumeState::from_journal(&journal).unwrap();
    assert!(resumed.title_by_user);
    assert_eq!(resumed.title.as_deref(), Some("Моё"));
}
