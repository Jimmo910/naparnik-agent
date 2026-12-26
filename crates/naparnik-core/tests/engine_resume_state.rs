//! What the first messages after a restart tell the service about the previous run.

#![cfg(test)]

mod common;

use common::{Harness, ROOT, budget, config, policy};
use naparnik_api::{CompactStatus, OutgoingContent, OutgoingMessage, ToolStatus};
use naparnik_core::config::{CompactSettings, PermissionMode, Ratio};
use naparnik_core::engine::{Engine, ResumeState};
use naparnik_core::protocol::{
    CallStatus, Event, Op, PlanItem, PlanStatus, ToolCallInfo, ToolKind,
};
use naparnik_core::rewind::{Place, Request};
use naparnik_core::session::{
    JournalSink, JournalWriter, PendingCall, SessionMeta, SessionState, read_journal,
};
use naparnik_core::tool::ToolRegistry;
use naparnik_testkit::{ScriptedBackend, SseBuilder};

fn saved(pending: bool, write: impl FnOnce(&mut JournalWriter)) -> ResumeState {
    let dir = tempfile::tempdir().unwrap();
    let meta = SessionMeta::new(ROOT.into(), ROOT.into(), "https://example.invalid".into());
    let mut w = JournalWriter::create(dir.path(), &meta).unwrap();
    w.event(&Event::ConversationStarted {
        conversation_uuid: "conv-1".into(),
    })
    .unwrap();
    let mut pending_calls = Vec::new();
    if pending {
        let answer = |uuid: &str| Event::AssistantMessage {
            uuid: uuid.into(),
            text: String::new(),
            tool_calls: vec![ToolCallInfo {
                id: "c1".into(),
                name: "run_command".into(),
                arguments: "{}".into(),
            }],
            perhaps_cut: false,
        };
        // The same id in an earlier answer must not supply a result for this one.
        w.event(&answer("a0")).unwrap();
        w.event(&finished(CallStatus::Ok)).unwrap();
        w.event(&answer("a1")).unwrap();
        pending_calls.push(PendingCall {
            id: "c1".into(),
            name: "run_command".into(),
        });
    }
    // A crash can leave just this state followed by the events of the calls.
    w.state(&SessionState {
        conversation_uuid: Some("conv-1".into()),
        leaf_uuid: Some("a1".into()),
        unconfirmed_calls: Vec::new(),
        pending_calls,
        preamble_due: false,
        mode: PermissionMode::Ask,
        title: None,
        extra_dirs: Vec::new(),
    })
    .unwrap();
    write(&mut w);
    let path = w.path().unwrap().to_path_buf();
    drop(w);
    ResumeState::from_journal(&read_journal(&path).unwrap()).unwrap()
}

async fn first_input(
    resume: ResumeState,
    closing: Option<&str>,
    compact: bool,
) -> Vec<OutgoingMessage> {
    let script = ScriptedBackend::new();
    script.expect_get_conversation(Ok(()));
    let mut parent = "a1";
    if let Some(status) = closing {
        script.expect_send(SseBuilder::new().tool_message(
            "t1",
            "a1",
            "c1",
            "run_command",
            status,
            None,
        ));
        parent = "t1";
    }
    if compact {
        script.expect_compact(Ok(CompactStatus::Finished));
    }
    script
        .expect_send(
            SseBuilder::new()
                .user_echo("u2", Some(parent))
                .assistant_start("a2", "u2")
                .assistant_final("a2", "u2", "Done", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let mut config = config();
    config.resume = Some(resume);
    config.compact = CompactSettings {
        auto: true,
        auto_threshold: Ratio::new(0.80).unwrap(),
    };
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
    assert!(matches!(h.next().await, Event::SessionStarted { .. }));
    h.input("continue");
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    let sent = h.sent();
    h.finish().await;
    sent
}

fn started() -> Event {
    Event::ToolCallStarted {
        call_id: "c1".into(),
        name: "run_command".into(),
        summary: String::new(),
        kind: ToolKind::Client,
    }
}

fn finished(status: CallStatus) -> Event {
    Event::ToolCallFinished {
        call_id: "c1".into(),
        status,
        output_preview: "wrote report".into(),
        missing: false,
    }
}

#[tokio::test]
async fn finished_calls_keep_their_status_and_preview() {
    for (status, expected, echo) in [
        (CallStatus::Ok, ToolStatus::Ok, "ok"),
        (CallStatus::Error, ToolStatus::Error, "error"),
        (CallStatus::Timeout, ToolStatus::Timeout, "timeout"),
    ] {
        let resume = saved(true, |w| {
            w.event(&started()).unwrap();
            w.event(&finished(status)).unwrap();
        });
        let sent = first_input(resume, Some(echo), false).await;
        assert!(sent[0].no_generate);
        let OutgoingContent::ToolResults(results) = &sent[0].content else {
            panic!("expected tool results")
        };
        assert_eq!(results[0].tool_call_id, "c1");
        assert_eq!(results[0].status, expected);
        let text = results[0].content.as_deref().unwrap();
        assert!(text.contains("wrote report") && text.contains("before repeating"));
        assert!(!text.contains("was not run"));
    }
}

#[tokio::test]
async fn a_reused_call_id_does_not_pick_up_an_earlier_result() {
    let resume = saved(true, |_| {});
    let sent = first_input(resume, Some("rejected"), false).await;
    let OutgoingContent::ToolResults(results) = &sent[0].content else {
        panic!("expected tool results")
    };
    assert_eq!(results[0].status, ToolStatus::Rejected);
    let text = results[0].content.as_deref().unwrap();
    assert!(text.contains("was not run"));
}

#[tokio::test]
async fn refusals_and_server_approvals_are_never_replayed_as_completed_commands() {
    for status in [CallStatus::Rejected, CallStatus::Accepted] {
        let resume = saved(true, |w| {
            w.event(&started()).unwrap();
            w.event(&finished(status)).unwrap();
        });
        let sent = first_input(resume, Some("rejected"), false).await;
        let OutgoingContent::ToolResults(results) = &sent[0].content else {
            panic!("expected tool results")
        };
        assert_eq!(results[0].status, ToolStatus::Rejected);
        let text = results[0].content.as_deref().unwrap();
        assert!(!text.contains("wrote report"));
        if status == CallStatus::Accepted {
            assert!(text.contains("unknown whether") && !text.contains("was not run"));
        } else {
            assert!(text.contains("was not run") && !text.contains("unknown whether"));
        }
    }
}

fn rejected(reason: &str) -> Event {
    Event::ToolCallFinished {
        call_id: "c1".into(),
        status: CallStatus::Rejected,
        output_preview: reason.into(),
        missing: false,
    }
}

const CLOSED: &str = "Вызов не выполнен: пользователь отправил новое сообщение";

#[tokio::test]
async fn an_old_closing_before_new_input_cannot_erase_a_completed_call() {
    let resume = saved(true, |w| {
        w.event(&started()).unwrap();
        w.event(&finished(CallStatus::Ok)).unwrap();
        w.event(&rejected(CLOSED)).unwrap();
    });
    let sent = first_input(resume, Some("ok"), false).await;
    let OutgoingContent::ToolResults(results) = &sent[0].content else {
        panic!("expected tool results")
    };
    assert_eq!(results[0].status, ToolStatus::Ok);
    let text = results[0].content.as_deref().unwrap();
    assert!(text.contains("wrote report") && !text.contains("was not run"));
}

#[tokio::test]
async fn an_old_closing_before_new_input_preserves_uncertainty_and_real_refusals() {
    let limit = "Ход остановлен: достигнут предел серверных инструментов \
        подряд без подтверждения, пользователь не разрешил продолжать";
    let approved = || finished(CallStatus::Accepted);
    let stopped = || rejected("Ход прерван до запуска инструмента");
    let interrupted = rejected("Прервано пользователем");
    for (before, reason, unknown) in [
        (vec![started(), approved()], CLOSED, true),
        (vec![started()], CLOSED, true),
        (vec![started(), interrupted], CLOSED, true),
        (vec![started(), approved(), stopped()], CLOSED, false),
        (vec![started(), approved()], limit, false),
        (vec![], CLOSED, false),
    ] {
        let resume = saved(true, |w| {
            for event in before {
                w.event(&event).unwrap();
            }
            w.event(&rejected(reason)).unwrap();
        });
        let sent = first_input(resume, Some("rejected"), false).await;
        let OutgoingContent::ToolResults(results) = &sent[0].content else {
            panic!("expected tool results")
        };
        assert_eq!(results[0].status, ToolStatus::Rejected);
        let text = results[0].content.as_deref().unwrap();
        assert_eq!(text.contains("unknown whether"), unknown);
        assert_eq!(text.contains("was not run"), !unknown);
    }
}

#[tokio::test]
async fn a_start_without_a_finish_leaves_execution_uncertain() {
    let resume = saved(true, |w| w.event(&started()).unwrap());
    let sent = first_input(resume, Some("rejected"), false).await;
    let OutgoingContent::ToolResults(results) = &sent[0].content else {
        panic!("expected tool results")
    };
    assert_eq!(results[0].status, ToolStatus::Rejected);
    let text = results[0].content.as_deref().unwrap();
    assert!(text.contains("unknown whether") && text.contains("before repeating"));
    assert!(!text.contains("was not run"));
}

fn usage(context_tokens: u64) -> Event {
    Event::Usage {
        prompt_tokens: context_tokens,
        cached_tokens: 0,
        completion_tokens: 0,
        context_tokens,
        max_context: 1000,
    }
}

#[tokio::test]
async fn a_restart_keeps_the_hold_until_the_context_dips_or_grows() {
    for (after, compact) in [
        (&[850][..], false),
        (&[300, 850], true),
        (&[850, 950], true),
        (&[850, 790, 850], true),
    ] {
        let resume = saved(false, |w| {
            w.event(&usage(850)).unwrap();
            w.event(&Event::Compacted {
                status: "compact_limited".into(),
            })
            .unwrap();
            for &used in after {
                w.event(&usage(used)).unwrap();
            }
        });
        first_input(resume, None, compact).await;
    }
}

fn plan(step: &str) -> Event {
    Event::PlanUpdated {
        explanation: Some("Check totals".into()),
        items: vec![PlanItem {
            step: step.into(),
            status: PlanStatus::InProgress,
        }],
    }
}

#[tokio::test]
async fn the_last_plan_survives_resume_and_compaction() {
    for compact in [true, false] {
        let resume = saved(false, |w| {
            w.event(&plan("obsolete")).unwrap();
            w.event(&plan("verify rows")).unwrap();
            w.event(&usage(if compact { 850 } else { 300 })).unwrap();
        });
        let sent = first_input(resume, None, compact).await;
        let OutgoingContent::Text(text) = &sent[0].content else {
            panic!("expected user message")
        };
        assert!(text.contains("Check totals\n[~] verify rows"));
        assert!(!text.contains("obsolete"));
        assert!(compact || !text.contains("kept over the compaction"));
    }
}

#[tokio::test]
async fn a_rewind_without_a_new_state_keeps_the_result_of_the_pending_call() {
    let resume = saved(true, |w| {
        w.event(&started()).unwrap();
        w.event(&finished(CallStatus::Ok)).unwrap();
        w.event(&plan("old plan")).unwrap();
        w.event(&usage(850)).unwrap();
        // The process stopped after recording the rewind, before saving its new position.
        w.op(&Op::Rewind(Box::new(Request {
            message: 1,
            to: Some(Place {
                conversation: "conv-1".into(),
                parent: Some("a0".into()),
                preamble: false,
            }),
            files: vec![],
        })))
        .unwrap();
    });
    let sent = first_input(resume, Some("ok"), false).await;
    let OutgoingContent::ToolResults(results) = &sent[0].content else {
        panic!("expected tool results")
    };
    assert_eq!(sent[0].parent_uuid.as_deref(), Some("a1"));
    assert_eq!(results[0].status, ToolStatus::Ok);
    let preview = results[0].content.as_deref().unwrap();
    assert!(preview.contains("wrote report") && !preview.contains("was not run"));
    let OutgoingContent::Text(text) = &sent[1].content else {
        panic!("expected user message")
    };
    assert!(!text.contains("old plan"));
}

#[tokio::test]
async fn rewinding_the_conversation_clears_the_plan_and_usage_but_rewinding_files_keeps_them() {
    for conversation in [true, false] {
        let resume = saved(false, |w| {
            w.event(&plan("verify rows")).unwrap();
            w.event(&usage(850)).unwrap();
            w.op(&Op::Rewind(Box::new(Request {
                message: 1,
                to: conversation.then(|| Place {
                    conversation: "conv-1".into(),
                    parent: Some("a1".into()),
                    preamble: false,
                }),
                files: vec![],
            })))
            .unwrap();
        });
        let sent = first_input(resume, None, !conversation).await;
        let OutgoingContent::Text(text) = &sent[0].content else {
            panic!("expected user message")
        };
        assert_eq!(text.contains("verify rows"), !conversation);
    }
}
