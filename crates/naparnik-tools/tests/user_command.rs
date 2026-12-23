#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `!command` through the engine with the real `run_command`: it runs without a question also
//! where the model's commands are denied, its result goes to the model with the next message
//! only, and an interrupt stops it keeping the output it had.

use std::time::Duration;

use naparnik_api::{Budget, BudgetLimits, OutgoingContent};
use naparnik_core::background::{Background, Moved};
use naparnik_core::config::{PermissionMode, PermissionRules};
use naparnik_core::engine::{Engine, EngineConfig, EngineHandle};
use naparnik_core::permissions::PermissionPolicy;
use naparnik_core::protocol::{CallStatus, Event, Op};
use naparnik_core::tool::ToolRegistry;
use naparnik_testkit::{ScriptedBackend, SseBuilder};

const WAIT: Duration = Duration::from_secs(60);

fn start(script: &ScriptedBackend, root: &std::path::Path) -> EngineHandle {
    start_with(script, root, &Background::default())
}

fn start_with(
    script: &ScriptedBackend,
    root: &std::path::Path,
    background: &Background,
) -> EngineHandle {
    let mut tools = ToolRegistry::new();
    naparnik_tools::register_session_tools(&mut tools, None, background).unwrap();
    // Plan mode and a deny rule: neither is about the user's own commands.
    let rules = PermissionRules {
        deny: vec!["run_command".to_owned()],
        ..PermissionRules::default()
    };
    let policy = PermissionPolicy::new(PermissionMode::Plan, &rules, root, Vec::new()).unwrap();
    let mut config = EngineConfig::new(root.to_path_buf(), root.to_path_buf());
    config.session_id = "s1".to_owned();
    config.background = background.clone();
    Engine::spawn(script.shared(), tools, policy, config)
}

#[allow(clippy::panic)] // test helper: panicking fails the test
async fn next(engine: &mut EngineHandle) -> Event {
    tokio::time::timeout(WAIT, engine.events.recv())
        .await
        .unwrap()
        .unwrap_or_else(|| panic!("the engine stopped"))
}

/// The events up to the end of the turn.
async fn turn(engine: &mut EngineHandle) -> Vec<Event> {
    let mut events = Vec::new();
    loop {
        let event = next(engine).await;
        let end = matches!(
            event,
            Event::TurnCompleted { .. } | Event::TurnInterrupted | Event::Error { .. }
        );
        events.push(event);
        if end {
            return events;
        }
    }
}

fn command(engine: &EngineHandle, command: &str) {
    let command = command.to_owned();
    engine.ops.send(Op::UserCommand { command }).unwrap();
}

/// The text of the `n`th message sent to the server.
#[allow(clippy::panic)] // test helper: panicking fails the test
fn sent(script: &ScriptedBackend, n: usize) -> String {
    match &script.sent()[n].1.content {
        OutgoingContent::Text(text) => text.clone(),
        other => panic!("not a user message: {other:?}"),
    }
}

fn answer(script: &ScriptedBackend, user: &str, assistant: &str) {
    script.expect_send(SseBuilder::answer(user, assistant, "Ясно."));
}

#[tokio::test]
async fn the_command_runs_without_a_question_and_its_result_goes_with_the_next_message() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    script.always_budget(Ok(Budget {
        limits: BudgetLimits::default(),
    }));
    let mut engine = start(&script, tmp.path());
    assert!(matches!(
        next(&mut engine).await,
        Event::SessionStarted { .. }
    ));

    command(&engine, "echo marker-one");
    let events = turn(&mut engine).await;
    assert_eq!(events[0], Event::TurnStarted);
    assert!(
        matches!(&events[1], Event::ToolCallStarted { name, summary, .. }
            if name == "!" && summary == "echo marker-one"),
        "{events:?}"
    );
    let finished = events.iter().find_map(|e| match e {
        Event::ToolCallFinished {
            status,
            output_preview,
            ..
        } => Some((*status, output_preview.clone())),
        _ => None,
    });
    let (status, output) = finished.unwrap();
    assert_eq!(status, CallStatus::Ok);
    assert!(output.starts_with("exit code: 0"), "{output}");
    assert!(output.contains("marker-one"), "{output}");
    assert!(
        !events.iter().any(|e| matches!(
            e,
            Event::ApprovalRequested { .. } | Event::UserMessage { .. }
        )),
        "{events:?}"
    );
    assert!(script.sent().is_empty(), "nothing goes to the server yet");

    script.expect_create("conv-1");
    answer(&script, "u1", "a1");
    answer(&script, "u2", "a2");
    for text in ["что вышло?", "а теперь?"] {
        let text = text.to_owned();
        engine.ops.send(Op::UserInput { text }).unwrap();
        let events = turn(&mut engine).await;
        assert!(
            matches!(events.last(), Some(Event::TurnCompleted { .. })),
            "{events:?}"
        );
    }
    let first = sent(&script, 0);
    let block = "<user_command>\n$ echo marker-one\nexit code: 0\n";
    assert!(first.contains(block), "{first}");
    assert!(first.ends_with("</user_command>\n\nчто вышло?"), "{first}");
    assert_eq!(sent(&script, 1), "а теперь?");
}

#[tokio::test]
async fn an_interrupt_stops_the_command_and_keeps_its_output() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    script.always_budget(Ok(Budget {
        limits: BudgetLimits::default(),
    }));
    let mut engine = start(&script, tmp.path());
    next(&mut engine).await;

    let sleep = if cfg!(windows) {
        "echo marker-two; Start-Sleep -Seconds 50"
    } else {
        "echo marker-two; sleep 50"
    };
    command(&engine, sleep);
    loop {
        match next(&mut engine).await {
            Event::ToolOutputDelta { text, .. } if text.contains("marker-two") => break,
            _ => {}
        }
    }
    engine.ops.send(Op::Interrupt).unwrap();
    let events = turn(&mut engine).await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    let stopped = events.iter().any(|e| {
        matches!(e, Event::ToolCallFinished { status, output_preview, .. }
            if *status == CallStatus::Error && output_preview.contains("marker-two"))
    });
    assert!(stopped, "{events:?}");

    script.expect_create("conv-1");
    answer(&script, "u1", "a1");
    let text = "дальше".to_owned();
    engine.ops.send(Op::UserInput { text }).unwrap();
    turn(&mut engine).await;
    assert!(
        sent(&script, 0).contains("marker-two"),
        "{}",
        sent(&script, 0)
    );
}

/// Ctrl+B: the wait ends, the result says where the command is, and the model learns its id.
#[tokio::test]
async fn the_command_can_go_on_in_the_background() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    script.always_budget(Ok(Budget {
        limits: BudgetLimits::default(),
    }));
    let background = Background::default();
    let mut engine = start_with(&script, tmp.path(), &background);
    next(&mut engine).await;

    let sleep = if cfg!(windows) {
        "echo marker-three; Start-Sleep -Seconds 50"
    } else {
        "echo marker-three; sleep 50"
    };
    command(&engine, sleep);
    loop {
        match next(&mut engine).await {
            Event::ToolOutputDelta { text, .. } if text.contains("marker-three") => break,
            _ => {}
        }
    }
    assert_eq!(background.move_current(), Moved::Asked);
    let events = turn(&mut engine).await;
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { .. })),
        "{events:?}"
    );
    let told = events.iter().any(|e| {
        matches!(e, Event::ToolCallFinished { status, output_preview, .. }
            if *status == CallStatus::Ok && output_preview.contains("в фон"))
    });
    assert!(told, "{events:?}");

    script.expect_create("conv-1");
    answer(&script, "u1", "a1");
    let text = "дальше".to_owned();
    engine.ops.send(Op::UserInput { text }).unwrap();
    turn(&mut engine).await;
    let first = sent(&script, 0);
    assert!(first.contains("to the background"), "{first}");
    assert!(first.contains("id 1"), "{first}");
    background.close().await;
}
