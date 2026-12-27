#![cfg(test)]

use naparnik_core::refusal::DenyReason;
use naparnik_core::slash::{Command, parse};

use super::code::{calls, coder, repository};
use super::run::runner;
use super::*;

/// Follow the initial message of the test session with a review.
async fn review(session: &mut Session) -> Vec<Event> {
    session.turn().await;
    let Some(Command::Prompt(text)) = parse("/review") else {
        panic!("expected a review prompt");
    };
    session.op(Op::UserInput { text });
    session.turn().await
}

#[tokio::test]
async fn review_checks_the_code_role_from_the_call_and_from_a_file() {
    let named = json!({"title": "T", "task": "task-2", "agent": "writer", "role": "run"});
    let jobs = calls(vec![coder("c1", "task-1"), call("c2", "run_agent", &named)]);
    let fake = Fake::new(vec![
        (PARENT, vec![say("Ready."), jobs, say("Done.")]),
        ("task-1", vec![say("First.")]),
        ("task-2", vec![say("Second.")]),
    ]);
    let options = Options {
        agents: vec![("writer", "role: code")],
        ..Options::default()
    };
    let mut session = Session::start_in(repository(), fake, &options);
    let events = review(&mut session).await;
    assert_eq!(questions(&events), 0);
    assert_eq!(session.fake.server().created, 1);
    let results = session.fake.results(PARENT, 1);
    assert_eq!(results.len(), 2);
    let reason = DenyReason::ReviewReadOnly;
    for result in results {
        assert_eq!(result.status, ToolStatus::Error);
        assert_eq!(text_of(&result), reason.model());
        assert!(events.iter().any(|event| matches!(event,
            Event::ToolCallFinished { call_id, output_preview, .. }
                if call_id == &result.tool_call_id && output_preview == &reason.screen()
        )));
    }
    session.cleaned_up(&[]).await;
}

#[tokio::test]
async fn review_starts_run_and_research_agents() {
    let jobs = calls(vec![runner("c1", "task-1"), agent("c2", "task-2")]);
    let fake = Fake::new(vec![
        (PARENT, vec![say("Ready."), jobs, say("Done.")]),
        ("task-1", vec![say("Run result.")]),
        ("task-2", vec![say("Research result.")]),
    ]);
    let mut session = Session::start(fake, &Options::default());
    let events = review(&mut session).await;
    assert_eq!(questions(&events), 0);
    assert_eq!(session.fake.server().created, 3);
    let results = session.fake.results(PARENT, 1);
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|r| r.status == ToolStatus::Ok));
    assert!(text_of(&results[0]).ends_with("Run result."));
    assert!(text_of(&results[1]).ends_with("Research result."));
    session.cleaned_up(&["conv-2", "conv-3"]).await;
}
