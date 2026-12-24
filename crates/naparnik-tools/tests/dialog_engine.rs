#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `present_plan` and `ask_user` through the engine: only the user's own answer approves a plan,
//! the turn goes on in the new mode, and a session closed with an open question can be resumed.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use naparnik_api::{Budget, BudgetLimits, OutgoingContent, OutgoingMessage, ToolStatus};
use naparnik_core::config::{PermissionMode, PermissionRules};
use naparnik_core::engine::{Engine, EngineConfig, EngineHandle, ResumeState};
use naparnik_core::permissions::{Confirmations, PermissionPolicy};
use naparnik_core::protocol::{Decision, Event, Op};
use naparnik_core::session::{JournalWriter, SessionMeta, read_journal};
use naparnik_core::tool::ToolRegistry;
use naparnik_core::user_question::UserQuestion;
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use serde_json::json;

const WAIT: Duration = Duration::from_secs(20);

struct Session {
    script: ScriptedBackend,
    engine: EngineHandle,
    journal: PathBuf,
}

/// The assistant message `id` under `parent` with one call.
fn calls(sse: SseBuilder, id: &str, parent: &str, call: (&str, &str, &str)) -> SseBuilder {
    sse.assistant_start(id, parent)
        .assistant_final(id, parent, "", &[call], "tool_calls", None)
}

fn done(id: &str, parent: &str) -> SseBuilder {
    SseBuilder::new()
        .assistant_start(id, parent)
        .assistant_final(id, parent, "Готово.", &[], "stop", None)
}

fn plan_args() -> String {
    json!({"plan": "1. Создать a.txt"}).to_string()
}

/// A script whose first answer makes `call`.
fn asks(call: (&str, &str, &str)) -> ScriptedBackend {
    let script = ScriptedBackend::new();
    let first = SseBuilder::new().user_echo("u1", None);
    script
        .expect_create("conv-1")
        .expect_send(calls(first, "a1", "u1", call));
    script
}

impl Session {
    /// Confirmations are off and a rule allows the tools: neither may answer for the user.
    fn start(
        script: ScriptedBackend,
        root: &Path,
        mode: PermissionMode,
        resume: Option<ResumeState>,
    ) -> Self {
        script.always_budget(Ok(Budget {
            limits: BudgetLimits::default(),
        }));
        let mut tools = ToolRegistry::new();
        naparnik_tools::register_all(&mut tools).unwrap();
        naparnik_tools::register_dialog_tools(&mut tools).unwrap();
        let rules = PermissionRules {
            allow: vec!["present_plan".into(), "ask_user".into()],
            ..PermissionRules::default()
        };
        let policy = PermissionPolicy::new(mode, &rules, root, Vec::new())
            .unwrap()
            .with_confirmations(Confirmations::SkipAll);
        let meta = SessionMeta::new(root.into(), root.into(), "http://naparnik.test".into());
        let writer = JournalWriter::create(&root.join("data"), &meta).unwrap();
        let journal = writer.path().unwrap().to_path_buf();
        let mut config = EngineConfig::new(root.to_path_buf(), root.to_path_buf());
        config.journal = Some(Box::new(writer));
        config.resume = resume;
        let engine = Engine::spawn(script.shared(), tools, policy, config);
        let text = "go".to_owned();
        engine.ops.send(Op::UserInput { text }).unwrap();
        Self {
            script,
            engine,
            journal,
        }
    }

    /// The events up to the first that `last` accepts.
    #[allow(clippy::panic)] // test helper: panicking fails the test
    async fn until(&mut self, last: impl Fn(&Event) -> bool) -> Event {
        loop {
            let next = tokio::time::timeout(WAIT, self.engine.events.recv()).await;
            let event = next.unwrap().unwrap();
            if last(&event) {
                return event;
            }
            assert!(
                !matches!(
                    event,
                    Event::Error { .. } | Event::ApprovalRequested { .. } | Event::Question { .. }
                ),
                "{event:?}"
            );
        }
    }

    async fn question(&mut self) -> (u64, UserQuestion) {
        let event = self.until(|e| matches!(e, Event::Question { .. })).await;
        let Event::Question {
            request_id,
            question,
            ..
        } = event
        else {
            unreachable!("until gives a question");
        };
        (request_id, question)
    }

    async fn answer(&mut self, decision: Decision) -> UserQuestion {
        let (request_id, question) = self.question().await;
        let answer = Op::Approval {
            request_id,
            decision,
        };
        self.engine.ops.send(answer).unwrap();
        question
    }

    async fn completed(&mut self) {
        self.until(|e| matches!(e, Event::TurnCompleted { .. }))
            .await;
    }

    fn mode(&self) -> PermissionMode {
        self.engine.policy.borrow().mode()
    }

    fn saved_mode(&self) -> PermissionMode {
        let journal = read_journal(&self.journal).unwrap();
        journal.last_state.unwrap().mode
    }

    fn sent(&self) -> Vec<OutgoingMessage> {
        self.script.sent().into_iter().map(|(_, m)| m).collect()
    }

    async fn stop(mut self) {
        self.engine.ops.send(Op::Shutdown).unwrap();
        let stopped = tokio::time::timeout(WAIT, &mut self.engine.task).await;
        stopped.unwrap().unwrap();
        self.script.verify();
    }
}

/// The status and the text of the only tool result of `message`.
#[allow(clippy::panic)] // test helper: panicking fails the test
fn result(message: &OutgoingMessage) -> (ToolStatus, String) {
    let OutgoingContent::ToolResults(results) = &message.content else {
        panic!("not tool results: {message:?}");
    };
    assert_eq!(results.len(), 1);
    let text = results[0].content.clone().unwrap_or_default();
    (results[0].status, text)
}

fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    (dir, root)
}

#[tokio::test]
async fn an_approved_plan_is_carried_out_in_the_same_turn() {
    let (_dir, root) = project();
    let plan = plan_args();
    let script = asks(("c1", "present_plan", &plan));
    let write = json!({"path": "a.txt", "content": "x"}).to_string();
    let echo = SseBuilder::new().tool_message("t1", "a1", "c1", "present_plan", "ok", None);
    script
        .expect_send(calls(echo, "a2", "t1", ("c2", "write_file", &write)))
        .expect_send(done("a3", "t2"));
    let mut session = Session::start(script, &root, PermissionMode::Plan, None);
    let asked = session
        .answer(Decision::ApprovePlan {
            mode: PermissionMode::AutoEdit,
        })
        .await;
    assert_eq!(asked.body(), "1. Создать a.txt");
    session.completed().await;
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "x");
    assert_eq!(session.mode(), PermissionMode::AutoEdit);
    assert_eq!(session.saved_mode(), PermissionMode::AutoEdit);
    let sent = session.sent();
    let (status, text) = result(&sent[1]);
    assert_eq!(status, ToolStatus::Ok);
    assert!(
        text.starts_with("The user approved the plan. The permission mode is now auto-edit: "),
        "{text}"
    );
    session.stop().await;
}

#[tokio::test]
async fn nothing_but_the_answer_to_a_plan_approves_it() {
    let comment = Some("короче".to_owned());
    let approve = |mode| Decision::ApprovePlan { mode };
    for (decision, expected) in [
        (Decision::Allow, "The user did not approve the plan. "),
        (Decision::AllowAlways, "The user did not approve the plan. "),
        (Decision::FinishAgent, "The user did not approve the plan. "),
        (
            approve(PermissionMode::FullAuto),
            "The user did not approve the plan. ",
        ),
        (
            approve(PermissionMode::Plan),
            "The user did not approve the plan. ",
        ),
        (Decision::Deny { comment }, "wants it changed: короче\n"),
    ] {
        let (_dir, root) = project();
        let plan = plan_args();
        let script = asks(("c1", "present_plan", &plan));
        script.expect_send(done("a2", "t1"));
        let mut session = Session::start(script, &root, PermissionMode::Plan, None);
        session.answer(decision.clone()).await;
        session.completed().await;
        assert_eq!(session.mode(), PermissionMode::Plan, "{decision:?}");
        let (_, text) = result(&session.sent()[1]);
        assert!(text.contains(expected), "{decision:?}: {text}");
        session.stop().await;
    }
}

#[tokio::test]
async fn a_choice_gives_the_model_the_answer_and_never_a_mode() {
    let text = "Postgres".to_owned();
    let mode = PermissionMode::AutoEdit;
    for (decision, expected) in [
        (Decision::Answer { text }, "The user answered: Postgres"),
        (Decision::ApprovePlan { mode }, "The user gave no answer. "),
        (
            Decision::Deny { comment: None },
            "The user gave no answer. ",
        ),
    ] {
        let (_dir, root) = project();
        let options = [json!({"label": "SQLite"}), json!({"label": "Postgres"})];
        let args = json!({"question": "Which?", "options": options}).to_string();
        let script = asks(("c1", "ask_user", &args));
        script.expect_send(done("a2", "t1"));
        let mut session = Session::start(script, &root, PermissionMode::Ask, None);
        let asked = session.answer(decision.clone()).await;
        assert_eq!(asked.body(), "Which?");
        session.completed().await;
        assert_eq!(session.mode(), PermissionMode::Ask);
        let (status, text) = result(&session.sent()[1]);
        assert_eq!(status, ToolStatus::Ok);
        assert!(text.starts_with(expected), "{decision:?}: {text}");
        session.stop().await;
    }
}

#[tokio::test]
async fn an_interrupt_leaves_the_question_and_the_mode() {
    let (_dir, root) = project();
    let plan = plan_args();
    let script = asks(("c1", "present_plan", &plan));
    script.expect_send(SseBuilder::new().tool_message(
        "t1",
        "a1",
        "c1",
        "present_plan",
        "rejected",
        None,
    ));
    let mut session = Session::start(script, &root, PermissionMode::Plan, None);
    session.question().await;
    session.engine.ops.send(Op::Interrupt).unwrap();
    // The user answered the question: nobody interrupted the call.
    let closed = session
        .until(|e| matches!(e, Event::ToolCallFinished { .. }))
        .await;
    let Event::ToolCallFinished { output_preview, .. } = closed else {
        unreachable!("until gives the end of the call");
    };
    assert_eq!(output_preview, "План не утверждён, ход остановлен");
    session.until(|e| matches!(e, Event::TurnInterrupted)).await;
    assert_eq!(session.mode(), PermissionMode::Plan);
    let (status, text) = result(&session.sent()[1]);
    assert_eq!(status, ToolStatus::Rejected);
    assert!(text.contains("did not approve the plan"), "{text}");
    session.stop().await;
}

/// The program ends while the question is open: the resumed session first closes the call, so
/// that the server's conversation goes on.
#[tokio::test]
async fn a_session_closed_with_an_open_question_is_resumed() {
    let (_dir, root) = project();
    let plan = plan_args();
    let script = asks(("c1", "present_plan", &plan));
    let mut session = Session::start(script, &root, PermissionMode::Plan, None);
    session.question().await;
    session.engine.task.abort();
    let journal = read_journal(&session.journal).unwrap();
    assert_eq!(
        journal.last_state.as_ref().unwrap().mode,
        PermissionMode::Plan
    );

    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_send(SseBuilder::new().tool_message(
            "t1",
            "a1",
            "c1",
            "present_plan",
            "rejected",
            None,
        ))
        .expect_send(
            SseBuilder::new()
                .user_echo("u2", Some("t1"))
                .assistant_start("a2", "u2")
                .assistant_final("a2", "u2", "Продолжаю.", &[], "stop", None),
        );
    let resume = ResumeState::from_journal(&journal).unwrap();
    let mut session = Session::start(script, &root, PermissionMode::Plan, Some(resume));
    session.completed().await;
    let sent = session.sent();
    let (status, _) = result(&sent[0]);
    assert_eq!(status, ToolStatus::Rejected);
    assert_eq!(sent[1].parent_uuid.as_deref(), Some("t1"));
    session.stop().await;
}
