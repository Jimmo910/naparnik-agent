//! The `!tool(...)` calls of `.workmate` skills, run by the engine
//! ([`naparnik_core::engine::SkillTools`]): decided by the engine's LIVE policy (a later
//! `SetMode` counts), never asked about, cut to the configured output limit.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use common::{Harness, Log, ROOT, budget, config, policy};
use naparnik_core::config::{HookEvent, PermissionMode};
use naparnik_core::engine::{SkillToolCall, SkillToolResults};
use naparnik_core::hooks::{HookAnswer, HookCall, HookRunner};
use naparnik_core::permissions::Confirmations;
use naparnik_core::protocol::{Event, Op, Risk};
use naparnik_core::tool::{PathAccess, Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use serde_json::{Value, json};
use tokio::sync::{Barrier, mpsc};
use tokio_util::sync::CancellationToken;

/// A tool that reads (or, with `risk: Edit`, writes) the `path` argument and answers
/// `<repeat> x "text of <path>"`; it logs every run.
struct PathTool {
    name: &'static str,
    risk: Risk,
    log: Log,
    blocked: Option<mpsc::UnboundedSender<CancellationToken>>,
}

fn path_of(args: &Value) -> PathBuf {
    PathBuf::from(args["path"].as_str().unwrap_or_default())
}

#[async_trait]
impl Tool for PathTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.to_owned(),
            description: "path tool".to_owned(),
            parameters: json!({"type": "object"}),
        }
    }

    fn risk(&self, _: &Value, _: &ToolContext) -> Risk {
        self.risk
    }

    fn paths(&self, args: &Value, _: &ToolContext) -> Vec<PathAccess> {
        if self.risk == Risk::ReadOnly {
            vec![PathAccess::Read(path_of(args))]
        } else {
            vec![PathAccess::Write(path_of(args))]
        }
    }

    fn summary(&self, args: &Value, _: &ToolContext) -> String {
        path_of(args).display().to_string()
    }

    /// The argument `must_ask`.
    fn must_ask(&self, args: &Value, _: &ToolContext) -> Option<String> {
        args.get("must_ask")?.as_str().map(str::to_owned)
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let path = path_of(&args);
        self.log
            .push(format!("run {} {}", self.name, path.display()));
        if let Some(started) = &self.blocked {
            started.send(ctx.cancel.clone()).unwrap();
            // A read that cannot itself observe cancellation.
            Barrier::new(2).wait().await;
        }
        let repeat = usize::try_from(args["repeat"].as_u64().unwrap_or(1)).unwrap();
        ToolOutput::ok(format!("text of {}", path.display()).repeat(repeat))
    }
}

fn tools(log: &Log) -> ToolRegistry {
    let mut registry = ToolRegistry::new();
    for (name, risk) in [("read_file", Risk::ReadOnly), ("edit_file", Risk::Edit)] {
        registry
            .register(Arc::new(PathTool {
                name,
                risk,
                log: log.clone(),
                blocked: None,
            }))
            .unwrap();
    }
    registry
}

fn read(path: &str) -> SkillToolCall {
    SkillToolCall {
        tool: "read_file".to_owned(),
        arguments: json!({"path": path}),
    }
}

fn refused(results: &SkillToolResults, i: usize) -> bool {
    results.results[i].contains("was not run") && results.results[i].contains("read_file")
}

struct WarningHook;

#[async_trait]
impl HookRunner for WarningHook {
    fn wants(&self, event: HookEvent, _: Option<&str>) -> bool {
        event == HookEvent::AfterTool
    }

    async fn run(&self, _: HookCall, ctx: &ToolContext) -> HookAnswer {
        ctx.emit(Event::ToolOutputDelta {
            call_id: "c1".into(),
            text: "progress".into(),
        });
        ctx.emit(Event::Warning {
            message: "hook failed".into(),
        });
        HookAnswer::default()
    }
}

#[tokio::test]
async fn a_skill_returns_after_tool_warnings_without_live_output() {
    let mut config = config();
    config.hooks = Some(Arc::new(WarningHook));
    let mut h = Harness::start(
        ScriptedBackend::new(),
        tools(&Log::default()),
        policy(PermissionMode::Ask),
        config,
    )
    .await;
    let path = format!("{ROOT}/a.txt");
    let out = h.engine.skill_tools.run(vec![read(&path)]).await;
    assert_eq!(out.results, [format!("text of {path}")]);
    assert_eq!(out.warnings, ["hook failed"]);
    h.send(Op::Shutdown);
    h.engine.task.await.unwrap();
    assert!(h.engine.events.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn dropping_a_skill_cancels_the_read_and_frees_the_engine() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Ок."))
        .always_budget(Ok(budget()));
    let (started, mut tokens) = mpsc::unbounded_channel();
    let mut registry = ToolRegistry::new();
    registry
        .register(Arc::new(PathTool {
            name: "read_file",
            risk: Risk::ReadOnly,
            log: Log::default(),
            blocked: Some(started),
        }))
        .unwrap();
    let mut h = Harness::start(script, registry, policy(PermissionMode::Ask), config()).await;
    let calls = vec![
        read(&format!("{ROOT}/a.txt")),
        read(&format!("{ROOT}/b.txt")),
    ];
    let token = tokio::select! {
        answer = h.engine.skill_tools.run(calls) => panic!("unexpected answer: {answer:?}"),
        token = tokens.recv() => token.unwrap(),
    };
    // The losing run future is gone. The barrier is still closed.
    h.input("дальше");
    assert_eq!(h.next().await, Event::TurnStarted);
    assert!(token.is_cancelled());
    assert!(tokens.try_recv().is_err(), "the second read never starts");
    h.turn().await;
    h.finish().await;
}

/// `full-auto` with confirmations off reads outside the project without a question; after
/// `SetMode(plan)` the same call is refused (plan mode denies paths outside the project): the
/// engine's live policy decides, not a copy taken at the start.
#[tokio::test]
async fn a_later_mode_change_is_seen() {
    let log = Log::default();
    let policy = policy(PermissionMode::FullAuto).with_confirmations(Confirmations::SkipAll);
    let h = Harness::start(ScriptedBackend::new(), tools(&log), policy, config()).await;
    let first = h
        .engine
        .skill_tools
        .run(vec![read("/elsewhere/a.txt")])
        .await;
    assert_eq!(first.results, ["text of /elsewhere/a.txt"]);
    assert!(first.warnings.is_empty(), "{:?}", first.warnings);

    h.send(Op::SetMode {
        mode: PermissionMode::Plan,
    });
    let second = h
        .engine
        .skill_tools
        .run(vec![read("/elsewhere/a.txt")])
        .await;
    assert!(refused(&second, 0), "{:?}", second.results);
    assert_eq!(second.warnings.len(), 1, "{:?}", second.warnings);
    assert_eq!(log.lines(), ["run read_file /elsewhere/a.txt"]);
    // Inside the project plan mode still reads.
    let inside = h
        .engine
        .skill_tools
        .run(vec![read(&format!("{ROOT}/a.txt"))])
        .await;
    assert_eq!(inside.results, [format!("text of {ROOT}/a.txt")]);
}

/// A secret file, a call the policy would ask about (outside the project in `ask` mode), a
/// tool that writes and an unknown tool: each refused with a note and a warning, nothing is
/// asked; the allowed call between them runs, results stay in call order.
#[tokio::test]
async fn only_what_runs_without_a_question_runs() {
    let log = Log::default();
    let mut h = Harness::start(
        ScriptedBackend::new(),
        tools(&log),
        policy(PermissionMode::Ask),
        config(),
    )
    .await;
    let calls = vec![
        read(&format!("{ROOT}/.env")),
        read("/elsewhere/a.txt"),
        read(&format!("{ROOT}/src/m.bsl")),
        SkillToolCall {
            tool: "edit_file".to_owned(),
            arguments: json!({"path": format!("{ROOT}/b.txt")}),
        },
        SkillToolCall {
            tool: "nope".to_owned(),
            arguments: json!({}),
        },
    ];
    let out = h.engine.skill_tools.run(calls).await;
    assert_eq!(out.results.len(), 5, "{:?}", out.results);
    assert!(refused(&out, 0) && refused(&out, 1), "{:?}", out.results);
    assert_eq!(out.results[2], format!("text of {ROOT}/src/m.bsl"));
    assert!(out.results[3].contains("edit_file"), "{:?}", out.results);
    assert!(out.results[4].contains("nope"), "{:?}", out.results);
    assert_eq!(out.warnings.len(), 4, "{:?}", out.warnings);
    assert_eq!(log.lines(), [format!("run read_file {ROOT}/src/m.bsl")]);
    // No question, no other event: the next event is the turn the next input starts.
    assert!(h.engine.events.try_recv().is_err());
}

/// The policy allows the read, the tool wants a question about this very call
/// ([`Tool::must_ask`]): refused, as nothing is asked here.
#[tokio::test]
async fn a_call_the_tool_wants_asked_about_is_refused() {
    let log = Log::default();
    let h = Harness::start(
        ScriptedBackend::new(),
        tools(&log),
        policy(PermissionMode::Ask),
        config(),
    )
    .await;
    let call = SkillToolCall {
        tool: "read_file".to_owned(),
        arguments: json!({"path": format!("{ROOT}/a.txt"), "must_ask": "why"}),
    };
    let out = h.engine.skill_tools.run(vec![call]).await;
    assert!(refused(&out, 0), "{:?}", out.results);
    assert_eq!(out.warnings.len(), 1, "{:?}", out.warnings);
    assert!(log.lines().is_empty(), "{:?}", log.lines());
}

/// The configured output limit of the session applies (the head and the tail are kept).
#[tokio::test]
async fn results_are_cut_to_the_configured_limit() {
    let log = Log::default();
    let mut config = config();
    config.limits.max_output_chars = 100;
    let h = Harness::start(
        ScriptedBackend::new(),
        tools(&log),
        policy(PermissionMode::Ask),
        config,
    )
    .await;
    let call = SkillToolCall {
        tool: "read_file".to_owned(),
        arguments: json!({"path": format!("{ROOT}/big.txt"), "repeat": 1000}),
    };
    let out = h.engine.skill_tools.run(vec![call]).await;
    let text = &out.results[0];
    assert!(text.chars().count() < 300, "{}", text.len());
    assert!(text.starts_with("text of "), "{text}");
    assert!(text.ends_with("big.txt"), "{text}");
}
