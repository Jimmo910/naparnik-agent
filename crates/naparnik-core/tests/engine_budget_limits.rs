//! Budget thresholds: one warning per limit and session at `warn_percent`; at `stop_percent` the
//! next turn asks to continue (interactive) or is refused (`exec`), unless the budget is ignored;
//! `Status` after each completed turn.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use common::{Harness, ROOT, policy};
use jiff::tz::{Offset, TimeZone};
use naparnik_api::{Budget, BudgetLimit, BudgetLimits, ErrorKind};
use naparnik_core::config::PermissionMode;
use naparnik_core::engine::EngineConfig;
use naparnik_core::protocol::{ApprovalKind, Decision, Event, Op};
use naparnik_core::session::{JournalWriter, SessionMeta, read_journal, recap};
use naparnik_core::tool::ToolRegistry;
use naparnik_testkit::{BackendCall, ScriptedBackend, SseBuilder};

const RESET: &str = "2026-12-18T15:00:00Z";
/// [`RESET`] as the messages show it: local time of the engine's zone (UTC+7), no offset.
const RESET_LOCAL: &str = "2026-12-18 22:00";

/// The test config with reset times shown in UTC+7.
fn config() -> EngineConfig {
    let mut config = common::config();
    config.time_zone = TimeZone::fixed(Offset::constant(7));
    config
}

fn limits(h5: f64, week: f64) -> Budget {
    Budget {
        limits: BudgetLimits {
            sliding_5h: Some(BudgetLimit {
                used_percent: h5,
                resets_at: Some(RESET.into()),
            }),
            weekly: Some(BudgetLimit {
                used_percent: week,
                resets_at: None,
            }),
        },
    }
}

fn warnings(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Warning { message } => Some(message.clone()),
            _ => None,
        })
        .collect()
}

async fn start(script: ScriptedBackend, config: EngineConfig) -> Harness {
    Harness::start(
        script,
        ToolRegistry::new(),
        policy(PermissionMode::Ask),
        config,
    )
    .await
}

#[tokio::test]
async fn warn_once_per_limit_and_status_after_each_turn() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "раз"))
        .expect_budget(Ok(limits(85.0, 10.0)))
        .expect_send(SseBuilder::answer("u2", "a2", "два"))
        .expect_budget(Ok(limits(90.0, 81.0)))
        .expect_send(SseBuilder::answer("u3", "a3", "три"))
        .expect_budget(Ok(limits(95.0, 85.0)));
    let mut h = start(script, config()).await;

    h.input("1");
    let events = h.turn().await;
    assert_eq!(
        warnings(&events),
        [format!(
            "лимит за 5 часов израсходован на 85 %, сброс {RESET_LOCAL}"
        )]
    );
    let n = events.len();
    assert_eq!(
        events[n - 2],
        Event::Status {
            context_percent: Some(1230.0 * 100.0 / 384000.0),
            sliding_5h_percent: Some(85.0),
            weekly_percent: Some(10.0),
            mode: PermissionMode::Ask,
        }
    );
    assert!(matches!(events[n - 1], Event::TurnCompleted { .. }));

    h.input("2");
    let events = h.turn().await;
    assert_eq!(
        warnings(&events),
        ["недельный лимит израсходован на 81 %, время сброса неизвестно"]
    );

    h.send(Op::SetMode {
        mode: PermissionMode::AutoEdit,
    });
    h.input("3");
    let events = h.turn().await;
    assert!(warnings(&events).is_empty(), "{events:?}");
    let n = events.len();
    assert!(
        matches!(&events[n - 2], Event::Status { sliding_5h_percent: Some(p), weekly_percent: Some(w), mode: PermissionMode::AutoEdit, .. } if *p == 95.0 && *w == 85.0),
        "{events:?}"
    );
    h.finish().await;
}

#[tokio::test]
async fn the_budget_shown_by_the_command_gates_the_very_next_turn() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "раз"))
        .expect_budget(Ok(limits(90.0, 10.0)));
    let mut h = start(script, config()).await;
    h.input("1");
    h.turn().await;
    h.send(Op::BudgetRead(limits(98.0, 11.0)));
    h.input("2");
    assert!(matches!(
        h.next().await,
        Event::Status {
            sliding_5h_percent: Some(98.0),
            weekly_percent: Some(11.0),
            ..
        }
    ));
    let events = h
        .until(|e| matches!(e, Event::ApprovalRequested { .. } | Event::Error { .. }))
        .await;
    assert!(matches!(
        events.last(),
        Some(Event::ApprovalRequested {
            kind: ApprovalKind::ContinueTurn,
            reason: Some(why),
            ..
        }) if why.contains(RESET_LOCAL)
    ));
    h.send(Op::Approval {
        request_id: Harness::request_id(&events),
        decision: Decision::Deny { comment: None },
    });
    assert_eq!(h.turn().await, [Event::TurnInterrupted]);
    assert_eq!(h.sent().len(), 1);
    h.finish().await;
}

#[tokio::test]
async fn at_the_stop_threshold_the_next_turn_asks_and_deny_sends_nothing() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "раз"))
        .expect_budget(Ok(limits(97.0, 10.0)))
        .expect_send(SseBuilder::answer("u3", "a3", "три"))
        .expect_budget(Ok(limits(50.0, 10.0)))
        .expect_send(SseBuilder::answer("u4", "a4", "четыре"))
        .expect_budget(Ok(limits(50.0, 10.0)));
    let mut h = start(script, config()).await;

    h.input("1");
    let events = h.turn().await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::ApprovalRequested { .. }))
    );

    let reason = format!(
        "лимит почти исчерпан: лимит за 5 часов израсходован на 97 % (сброс {RESET_LOCAL})"
    );
    h.input("2");
    let events = h
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    let Some(Event::ApprovalRequested {
        request_id,
        call_id,
        kind,
        summary,
        risk,
        reason: got,
        preview: None,
        agent: None,
        ..
    }) = events.last().cloned()
    else {
        unreachable!()
    };
    assert_eq!(call_id, None);
    assert_eq!(kind, ApprovalKind::ContinueTurn);
    assert_eq!(summary, "лимит за 5 часов: 97 %");
    assert_eq!(risk, None);
    assert_eq!(got.as_deref(), Some(reason.as_str()));
    h.send(Op::Approval {
        request_id,
        decision: Decision::Deny { comment: None },
    });
    let events = h.turn().await;
    assert_eq!(events, [Event::TurnInterrupted]);
    assert_eq!(h.sent().len(), 1, "the declined input is not sent");

    // Allowed: the turn runs; the new budget is under the threshold.
    h.input("3");
    let events = h
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    h.send(Op::Approval {
        request_id: Harness::request_id(&events),
        decision: Decision::Allow,
    });
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert_eq!(h.sent()[1], h.user(Some("a1"), "3"));

    h.input("4");
    let events = h.turn().await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::ApprovalRequested { .. }))
    );
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    h.finish().await;
}

fn exec_config(ignore: bool) -> EngineConfig {
    let mut config = config();
    config.non_interactive = true;
    config.prefetch_budget = true;
    config.ignore_budget = ignore;
    config
}

#[tokio::test]
async fn without_an_interface_the_stop_is_a_budget_error_with_the_reset_time() {
    let script = ScriptedBackend::new();
    script.expect_budget(Ok(limits(98.0, 99.5)));
    let mut h = start(script, exec_config(false)).await;

    h.input("сделай");
    let events = h.turn().await;
    assert_eq!(h.script.calls(), [BackendCall::Budget]);
    assert_eq!(warnings(&events).len(), 2, "{events:?}");
    assert_eq!(
        events.last(),
        Some(&Event::Error {
            rate_limit: None,
            kind: ErrorKind::BudgetExceeded,
            message: format!(
                "лимит почти исчерпан: лимит за 5 часов израсходован на 98 % (сброс {RESET_LOCAL}); \
                 недельный лимит израсходован на 99.5 % (время сброса неизвестно)"
            ),
        })
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::ApprovalRequested { .. }))
    );
    h.finish().await;
}

#[tokio::test]
async fn ignore_budget_runs_the_turn_at_the_stop_threshold() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "раз"))
        .expect_budget(Ok(limits(99.0, 99.0)))
        .expect_send(SseBuilder::answer("u2", "a2", "два"))
        .expect_budget(Ok(limits(99.0, 99.0)));
    let mut h = start(script, exec_config(true)).await;
    for input in ["1", "2"] {
        h.input(input);
        let events = h.turn().await;
        assert!(
            matches!(events.last(), Some(Event::TurnCompleted { .. })),
            "{events:?}"
        );
    }
    assert_eq!(h.sent().len(), 2);
    h.finish().await;
}

/// The growth in each `Event::Budget` of `events`: 5 hours, week.
fn grown(events: &[Event]) -> Vec<(Option<f64>, Option<f64>)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Budget {
                sliding_5h_growth,
                weekly_growth,
                ..
            } => Some((*sliding_5h_growth, *weekly_growth)),
            _ => None,
        })
        .collect()
}

/// The growth is counted from the reading of the turn before, over a new conversation too. A
/// lower reading gives none and is the next one's start; so does a limit that is not reported.
#[tokio::test]
async fn a_turn_says_how_much_each_limit_grew_since_the_reading_before() {
    let mut no_week = limits(2.25, 0.0);
    no_week.limits.weekly = None;
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "раз"))
        .expect_budget(Ok(limits(10.0, 3.0)))
        // After `/new`.
        .expect_create("conv-2")
        .expect_send(SseBuilder::answer("u2", "a2", "два"))
        .expect_budget(Ok(limits(10.4, 3.0)))
        .expect_send(SseBuilder::answer("u3", "a3", "три"))
        .expect_budget(Ok(limits(2.0, 3.5)))
        .expect_send(SseBuilder::answer("u4", "a4", "четыре"))
        .expect_budget(Ok(no_week))
        .expect_send(SseBuilder::answer("u5", "a5", "пять"))
        .expect_budget(Ok(limits(2.25, 4.0)));
    let mut h = start(script, config()).await;

    let expected = [
        (None, None),
        (Some(0.4), None),
        (None, Some(0.5)),
        (Some(0.25), None),
        (None, None),
    ];
    for (turn, want) in expected.into_iter().enumerate() {
        if turn == 1 {
            h.send(Op::NewConversation);
        }
        h.input("дальше");
        let events = h.turn().await;
        assert_eq!(grown(&events), [want], "turn {turn}: {events:?}");
    }
    h.finish().await;
}

/// A real journal for `config` in `dir`; returns its path.
fn journaled(config: &mut EngineConfig, dir: &Path) -> PathBuf {
    let meta = SessionMeta::new(ROOT.into(), ROOT.into(), "http://naparnik.test".into());
    let writer = JournalWriter::create(dir, &meta).unwrap();
    let path = writer.path().unwrap().to_path_buf();
    config.journal = Some(Box::new(writer));
    path
}

fn user_messages(events: &[Event]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::UserMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_turn_declined_at_the_budget_gate_is_not_a_user_message() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "раз"))
        .expect_budget(Ok(limits(97.0, 10.0)))
        .expect_send(SseBuilder::answer("u3", "a3", "три"))
        .expect_budget(Ok(limits(50.0, 10.0)));
    let tmp = tempfile::tempdir().unwrap();
    let mut config = config();
    let path = journaled(&mut config, tmp.path());
    let mut h = start(script, config).await;

    h.input("1");
    let events = h.turn().await;
    assert_eq!(user_messages(&events), ["1"]);

    h.input("2");
    let mut events = h
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    h.send(Op::Approval {
        request_id: Harness::request_id(&events),
        decision: Decision::Deny { comment: None },
    });
    events.extend(h.turn().await);
    assert!(user_messages(&events).is_empty(), "{events:?}");
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));

    h.input("3");
    let mut events = h
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    assert!(user_messages(&events).is_empty(), "{events:?}");
    h.send(Op::Approval {
        request_id: Harness::request_id(&events),
        decision: Decision::Allow,
    });
    events.extend(h.turn().await);
    assert_eq!(user_messages(&events), ["3"]);
    assert_eq!(events[0], Event::TurnStarted);
    h.finish().await;

    let journal = read_journal(&path).unwrap();
    assert_eq!(journal.user_messages(), ["1", "3"]);
    assert_eq!(recap(&journal).user_messages, ["1", "3"]);
    assert_eq!(journal.summary(SystemTime::now()).turns, 2);
}

#[tokio::test]
async fn an_exec_turn_refused_by_the_budget_leaves_no_user_message() {
    let script = ScriptedBackend::new();
    script.expect_budget(Ok(limits(98.0, 10.0)));
    let tmp = tempfile::tempdir().unwrap();
    let mut config = exec_config(false);
    let path = journaled(&mut config, tmp.path());
    let mut h = start(script, config).await;

    h.input("сделай");
    let events = h.turn().await;
    assert!(
        matches!(
            events.last(),
            Some(Event::Error {
                kind: ErrorKind::BudgetExceeded,
                ..
            })
        ),
        "{events:?}"
    );
    assert!(user_messages(&events).is_empty(), "{events:?}");
    h.finish().await;

    let journal = read_journal(&path).unwrap();
    assert!(journal.user_messages().is_empty());
    assert!(recap(&journal).user_messages.is_empty());
    assert_eq!(journal.summary(SystemTime::now()).turns, 0);
}
