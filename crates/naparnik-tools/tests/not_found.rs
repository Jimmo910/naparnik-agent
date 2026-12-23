#![allow(clippy::unwrap_used, clippy::expect_used)]
//! A file or directory that does not exist: Russian on the screen, English for the model, and
//! nothing looked up before the user answered.

use std::fs;
use std::path::Path;
use std::time::Duration;

use naparnik_api::{Budget, BudgetLimits, OutgoingContent, ToolStatus};
use naparnik_core::config::{PermissionMode, PermissionRules};
use naparnik_core::engine::{Engine, EngineConfig};
use naparnik_core::permissions::PermissionPolicy;
use naparnik_core::protocol::{CallStatus, Decision, Event, Op};
use naparnik_core::tool::{Tool, ToolContext, ToolOutcome, ToolOutput, ToolRegistry};
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use naparnik_tools::fs::{EditFile, Glob, Grep, ListDir, ReadFile};
use serde_json::{Value, json};
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(20);

fn setup() -> (TempDir, ToolContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let ctx = ToolContext::new(root.clone(), root);
    (dir, ctx)
}

async fn failed(tool: &dyn Tool, ctx: &ToolContext, args: Value) -> ToolOutput {
    let out = tool.run(args.clone(), ctx).await;
    assert_eq!(out.status, ToolOutcome::Error, "{args}: {}", out.text);
    out
}

fn texts(out: &ToolOutput) -> (&str, Option<&str>) {
    (out.text.as_str(), out.display.as_deref())
}

#[tokio::test]
async fn the_screen_is_russian_and_the_model_text_is_unchanged() {
    let (_tmp, ctx) = setup();
    let out = failed(&ReadFile, &ctx, json!({"path": "no.txt"})).await;
    assert_eq!(
        texts(&out),
        ("file not found: no.txt", Some("файла нет: no.txt"))
    );
    let no_dir = ("directory not found: no", Some("каталога нет: no"));
    let out = failed(&ListDir, &ctx, json!({"path": "no"})).await;
    assert_eq!(texts(&out), no_dir);
    let out = failed(&Glob, &ctx, json!({"pattern": "*", "path": "no"})).await;
    assert_eq!(texts(&out), no_dir);
    let out = failed(&Grep, &ctx, json!({"pattern": "x", "path": "no"})).await;
    assert_eq!(texts(&out), no_dir);
    let edit = json!({"path": "no.txt", "old_string": "a", "new_string": "b"});
    let out = failed(&EditFile, &ctx, edit).await;
    assert_eq!(
        texts(&out),
        (
            "file not found: no.txt; a new file is created with write_file",
            Some("файла нет: no.txt")
        )
    );
}

/// The calls of read, list and search are marked as "missing"; a failed edit and every other
/// failure are not.
#[tokio::test]
async fn only_a_missing_path_of_a_read_is_marked() {
    let (_tmp, ctx) = setup();
    fs::write(ctx.cwd.join("f.txt"), "x").unwrap();
    for (tool, args) in reads("no") {
        assert!(failed(tool, &ctx, args.clone()).await.missing, "{args}");
    }
    let edit = json!({"path": "no", "old_string": "a", "new_string": "b"});
    assert!(!failed(&EditFile, &ctx, edit).await.missing);
    // There, but not what the tool takes.
    let others: [(&dyn Tool, Value); 4] = [
        (&ReadFile, json!({"path": "."})),
        (&ListDir, json!({"path": "f.txt"})),
        (&Glob, json!({"pattern": "*", "path": "f.txt"})),
        (&ReadFile, json!({"path": "f.txt", "offset": 9})),
    ];
    for (tool, args) in others {
        assert!(!failed(tool, &ctx, args.clone()).await.missing, "{args}");
    }
    let out = failed(&Glob, &ctx, json!({"pattern": "*", "path": "f.txt"})).await;
    assert_eq!(out.display.as_deref(), Some("каталога нет: f.txt"));
}

/// Each reading tool with `path`.
fn reads(path: &str) -> [(&'static dyn Tool, Value); 4] {
    [
        (&ReadFile, json!({"path": path})),
        (&ListDir, json!({"path": path})),
        (&Glob, json!({"pattern": "*", "path": path})),
        (&Grep, json!({"pattern": "x", "path": path})),
    ]
}

/// The model is told where the project is for an absolute path outside it, and only then.
#[tokio::test]
async fn the_project_directory_is_named_for_a_path_outside_it_only() {
    let (_tmp, ctx) = setup();
    let elsewhere = tempfile::tempdir().unwrap();
    let outside = elsewhere.path().join("no").display().to_string();
    let inside = ctx.project_root.join("no").display().to_string();
    let root = ctx.project_root.display();
    let hint = format!("\nThe project directory is {root}: give paths inside it relative to it.");
    let edit = |path: &str| json!({"path": path, "old_string": "a", "new_string": "b"});

    let mut calls = reads(&outside).to_vec();
    calls.push((&EditFile, edit(&outside)));
    for (tool, args) in calls {
        let out = failed(tool, &ctx, args).await;
        assert!(out.text.ends_with(&hint), "{}", out.text);
        assert!(!out.display.unwrap().contains("project directory"));
    }
    for path in [inside.as_str(), "no", "../no"] {
        let mut calls = reads(path).to_vec();
        calls.push((&EditFile, edit(path)));
        for (tool, args) in calls {
            let out = failed(tool, &ctx, args).await;
            assert!(!out.text.contains("project directory"), "{}", out.text);
        }
    }
    // Started below the project root: relative paths start from there.
    let below = ctx.project_root.join("sub");
    fs::create_dir(&below).unwrap();
    let ctx = ToolContext::new(below.clone(), ctx.project_root.clone());
    let out = failed(&ReadFile, &ctx, json!({"path": outside})).await;
    let from = format!("relative to the current directory {}.", below.display());
    assert!(out.text.ends_with(&from), "{}", out.text);
}

/// What one `read_file` of `path` looked like through the engine in `ask` mode: the question, the
/// end of the call and the result the model got. `before_answer` runs while the question waits.
struct Turn {
    question: Event,
    finished: Event,
    status: ToolStatus,
    content: String,
}

#[allow(clippy::panic)] // test helper: panicking fails the test
async fn read_turn(
    root: &Path,
    path: &str,
    decision: Decision,
    before_answer: impl FnOnce(),
) -> Turn {
    let mut tools = ToolRegistry::new();
    naparnik_tools::register_file_tools(&mut tools).unwrap();
    let args = json!({"path": path}).to_string();
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(
            SseBuilder::new()
                .user_echo("u1", None)
                .assistant_start("a1", "u1")
                .assistant_final(
                    "a1",
                    "u1",
                    "",
                    &[("r1", "read_file", &args)],
                    "tool_calls",
                    None,
                ),
        )
        .expect_send(
            SseBuilder::new()
                .assistant_start("a2", "t1")
                .assistant_final("a2", "t1", "Готово.", &[], "stop", None),
        )
        .always_budget(Ok(Budget {
            limits: BudgetLimits::default(),
        }));
    let rules = PermissionRules::default();
    let policy = PermissionPolicy::new(PermissionMode::Ask, &rules, root, Vec::new()).unwrap();
    let mut config = EngineConfig::new(root.to_path_buf(), root.to_path_buf());
    config.session_id = "s1".to_owned();
    let mut engine = Engine::spawn(script.shared(), tools, policy, config);
    let go = Op::UserInput {
        text: "go".to_owned(),
    };
    engine.ops.send(go).unwrap();

    let mut before_answer = Some(before_answer);
    let (mut question, mut finished) = (None, None);
    loop {
        let event = tokio::time::timeout(WAIT, engine.events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            Event::TurnCompleted { .. } => break,
            Event::Error { message, .. } => panic!("{message}"),
            Event::ApprovalRequested { request_id, .. } => {
                before_answer.take().unwrap()();
                question = Some(event);
                let answer = Op::Approval {
                    request_id,
                    decision: decision.clone(),
                };
                engine.ops.send(answer).unwrap();
            }
            Event::ToolCallFinished { .. } => {
                assert!(question.is_some(), "the call ended without a question");
                finished = Some(event);
            }
            _ => {}
        }
    }
    engine.ops.send(Op::Shutdown).unwrap();
    tokio::time::timeout(WAIT, &mut engine.task)
        .await
        .unwrap()
        .unwrap();

    let sent = script.sent();
    let OutgoingContent::ToolResults(results) = &sent[1].1.content else {
        panic!("not tool results: {:?}", sent[1].1);
    };
    Turn {
        question: question.unwrap(),
        finished: finished.unwrap(),
        status: results[0].status,
        content: results[0].content.clone().unwrap_or_default(),
    }
}

/// Before the user answers, nothing tells whether a path outside the project exists: the call is
/// asked about the same way, a refusal says nothing about the path, and a file that appears while
/// the question waits is read.
#[tokio::test]
async fn nothing_is_looked_up_before_the_answer() {
    let project = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(project.path()).unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let file = fs::canonicalize(elsewhere.path()).unwrap().join("a.txt");
    let path = file.display().to_string();

    let deny = || Decision::Deny { comment: None };
    let absent = read_turn(&root, &path, deny(), || {}).await;
    fs::write(&file, "text").unwrap();
    let present = read_turn(&root, &path, deny(), || {}).await;
    assert_eq!(absent.question, present.question);
    assert_eq!(absent.finished, present.finished);
    assert_eq!(absent.status, ToolStatus::Rejected);
    assert_eq!(absent.content, present.content);

    let later = file.with_file_name("b.txt");
    let path = later.display().to_string();
    let appeared = read_turn(&root, &path, Decision::Allow, || {
        fs::write(&later, "text").unwrap();
    })
    .await;
    assert_eq!(appeared.status, ToolStatus::Ok, "{}", appeared.content);
}

/// Allowed, and there is no such file: an error for the model with the hint, "missing" for the
/// screen.
#[tokio::test]
async fn an_allowed_read_of_a_missing_file_ends_as_missing() {
    let project = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(project.path()).unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let path = elsewhere.path().join("no.txt").display().to_string();

    let turn = read_turn(&root, &path, Decision::Allow, || {}).await;
    assert_eq!(turn.status, ToolStatus::Error);
    assert!(
        turn.content.starts_with("file not found: "),
        "{}",
        turn.content
    );
    assert!(
        turn.content.contains("The project directory is"),
        "{}",
        turn.content
    );
    assert_eq!(
        turn.finished,
        Event::ToolCallFinished {
            call_id: "r1".into(),
            status: CallStatus::Error,
            output_preview: format!("файла нет: {path}"),
            missing: true,
        }
    );
}
