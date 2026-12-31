#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Added directories and live rule files through the engine with the real file tools.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use naparnik_api::{ApiError, Budget, BudgetLimits, OutgoingContent, ToolStatus};
use naparnik_core::config::{PermissionMode, PermissionRules, SandboxMode};
use naparnik_core::engine::{Engine, EngineConfig, EngineHandle, PreambleSource, ResumeState};
use naparnik_core::permissions::{PermissionPolicy, shown_root};
use naparnik_core::preamble::PreambleFacts;
use naparnik_core::protocol::{ApprovalKind, Decision, Event, Op};
use naparnik_core::rewind::{Place as RewindPlace, Request};
use naparnik_core::rules::{Place, Rules};
use naparnik_core::sandbox::{
    Availability, CommandSandbox, ProbeRunner, SandboxBackend, SandboxError, SandboxPolicy,
};
use naparnik_core::tool::ToolRegistry;
use naparnik_testkit::{ScriptedBackend, ScriptedStream, SseBuilder};
use serde_json::json;

const WAIT: Duration = Duration::from_secs(20);

struct Session {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    script: ScriptedBackend,
    engine: EngineHandle,
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn place() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    write(&base.join("proj/AGENTS.md"), "ROOT-RULES");
    write(&base.join("proj/sub/AGENTS.md"), "SUB-RULES");
    write(&base.join("proj/sub/a.txt"), "text of a");
    write(&base.join("lib/AGENTS.md"), "LIB-RULES");
    write(&base.join("lib/src/b.txt"), "text of b");
    (tmp, base)
}

impl Session {
    fn start(script: ScriptedBackend, extra: Option<Vec<PathBuf>>, silent: bool) -> Self {
        Self::start_in(script, extra, silent, CommandSandbox::off())
    }

    fn start_in(
        script: ScriptedBackend,
        extra: Option<Vec<PathBuf>>,
        silent: bool,
        sandbox: CommandSandbox,
    ) -> Self {
        let (tmp, base) = place();
        let extra = extra.map(|dirs| dirs.iter().map(|dir| base.join(dir)).collect());
        script.always_budget(Ok(Budget {
            limits: BudgetLimits::default(),
        }));
        let root = base.join("proj");
        let mut tools = ToolRegistry::new();
        naparnik_tools::register_all(&mut tools).unwrap();
        let rules = PermissionRules::default();
        let policy = PermissionPolicy::new(PermissionMode::Ask, &rules, &root, Vec::new()).unwrap();
        let mut config = EngineConfig::new(root.clone(), root.clone());
        config.session_id = "s1".to_owned();
        config.non_interactive = silent;
        config.sandbox = Arc::new(sandbox);
        let facts = PreambleFacts::detect(&root, &root, PermissionMode::Ask, tools.names());
        config.preamble = PreambleSource::Build {
            facts: Box::new(facts),
            files: Vec::new(),
        };
        let (live, _) = Rules::open(Place {
            project_root: root.clone(),
            cwd: root,
            user_config_dir: base.join("config"),
            workmate: None,
            memory: Some(base.join("data/MEMORY.md")),
            trusted: true,
            protected: Vec::new(),
        });
        config.rules = Some(Arc::new(live));
        config.resume = extra.map(|extra_dirs| ResumeState {
            context: Default::default(),
            conversation_uuid: "conv-1".into(),
            leaf_uuid: Some("a0".into()),
            pending_calls: Vec::new(),
            preamble_due: false,
            last_usage: None,
            title: None,
            extra_dirs,
            title_by_user: false,
            stopped: None,
        });
        let engine = Engine::spawn(script.shared(), tools, policy, config);
        Self {
            _tmp: tmp,
            base,
            script,
            engine,
        }
    }

    async fn until(&mut self, last: impl Fn(&Event) -> bool) -> Vec<Event> {
        let mut seen = Vec::new();
        loop {
            let event = tokio::time::timeout(WAIT, self.engine.events.recv())
                .await
                .unwrap()
                .unwrap();
            let done = last(&event);
            seen.push(event);
            if done {
                return seen;
            }
        }
    }

    fn input(&self, text: &str) {
        let text = text.to_owned();
        self.engine.ops.send(Op::UserInput { text }).unwrap();
    }

    async fn turn(&mut self, text: &str) -> Vec<Event> {
        self.input(text);
        self.until(|e| matches!(e, Event::TurnCompleted { .. }))
            .await
    }

    async fn add(&mut self, dir: &str) -> Event {
        let path = PathBuf::from(dir);
        self.engine.ops.send(Op::AddDir { path }).unwrap();
        let told = |e: &Event| matches!(e, Event::Notice { .. } | Event::Warning { .. });
        self.until(told).await.pop().unwrap()
    }

    /// The text of the `i`-th message sent.
    #[allow(clippy::panic)] // test helper: panicking fails the test
    fn user(&self, i: usize) -> String {
        match &self.script.sent()[i].1.content {
            OutgoingContent::Text(text) => text.clone(),
            other => panic!("not a user message: {other:?}"),
        }
    }

    #[allow(clippy::panic)] // test helper: panicking fails the test
    fn result(&self, i: usize) -> (ToolStatus, String) {
        match &self.script.sent()[i].1.content {
            OutgoingContent::ToolResults(results) => (
                results[0].status,
                results[0].content.clone().unwrap_or_default(),
            ),
            other => panic!("not tool results: {other:?}"),
        }
    }

    async fn stop(mut self) {
        self.engine.ops.send(Op::Shutdown).unwrap();
        tokio::time::timeout(WAIT, &mut self.engine.task)
            .await
            .unwrap()
            .unwrap();
        self.script.verify();
    }
}

/// An answer that calls `tool` with `args`, then the answer to its result.
fn calls(script: &ScriptedBackend, n: usize, tool: &str, args: &serde_json::Value) {
    let (user, first, results, second) = (
        format!("u{n}"),
        format!("a{n}"),
        format!("t{n}"),
        format!("b{n}"),
    );
    let (id, args) = (format!("c{n}"), args.to_string());
    let call = [(id.as_str(), tool, args.as_str())];
    script
        .expect_send(
            SseBuilder::new()
                .user_echo(&user, None)
                .assistant_start(&first, &user)
                .assistant_final(&first, &user, "", &call, "tool_calls", None),
        )
        .expect_send(
            SseBuilder::new()
                .tool_message(&results, &first, &id, tool, "ok", None)
                .assistant_start(&second, &results)
                .assistant_final(&second, &results, "Готово.", &[], "stop", None),
        );
}

#[tokio::test]
async fn reading_nested_rules_in_full_and_in_part() {
    for partial in [false, true] {
        let script = ScriptedBackend::new();
        script.expect_create("conv-1");
        let mut args = json!({"path": "sub/AGENTS.md"});
        if partial {
            args["limit"] = json!(1);
        }
        calls(&script, 1, "read_file", &args);
        let mut session = Session::start(script, None, false);
        let rules = "SUB-RULES\nsecond rule";
        write(&session.base.join("proj/sub/AGENTS.md"), rules);
        session.turn("прочитай правила").await;
        let (status, content) = session.result(1);
        assert_eq!(status, ToolStatus::Ok);
        assert!(content.starts_with("1\tSUB-RULES\n"), "{content}");
        if partial {
            assert!(!content.contains("2\tsecond rule"), "{content}");
            assert!(content.contains(rules), "{content}");
        } else {
            assert_eq!(content.matches("SUB-RULES").count(), 1, "{content}");
            assert!(content.contains("2\tsecond rule"), "{content}");
            assert!(content.contains("Apply lines 1-2 of the output above to this directory."));
        }
        session.stop().await;
    }
}

#[tokio::test]
async fn a_later_complete_read_refers_to_the_subdirectory_rules() {
    let script = ScriptedBackend::new();
    script.expect_create("conv-1");
    calls(&script, 1, "read_file", &json!({"path": "sub/a.txt"}));
    let args = json!({"path": "sub/AGENTS.md"});
    calls(&script, 2, "read_file", &args);
    calls(
        &script,
        3,
        "read_file",
        &json!({"path": "sub/AGENTS.md", "limit": 1}),
    );
    let mut session = Session::start(script, None, false);
    write(
        &session.base.join("proj/sub/AGENTS.md"),
        "SUB-RULES\nline 2",
    );
    session.turn("read a").await;
    session.turn("read rules").await;
    session.turn("read first line").await;
    assert!(session.result(1).1.contains("SUB-RULES"));
    let (status, content) = session.result(3);
    assert_eq!(status, ToolStatus::Ok);
    assert!(!content.contains("SUB-RULES"), "{content}");
    assert!(content.contains("AGENTS.md") && content.contains("already supplied"));
    assert!(session.result(5).1.starts_with("1\tSUB-RULES"));
    session.stop().await;
}

#[tokio::test]
async fn a_later_refusal_preserves_updates_to_earlier_directory_rules() {
    for replacement in [None, Some("new instructions")] {
        let script = ScriptedBackend::new();
        script.expect_create("conv-1");
        calls(&script, 1, "read_file", &json!({"path": "sub/a.txt"}));
        let read = [("c2", "read_file", r#"{"path":"AGENTS.md"}"#)];
        script.expect_send(
            SseBuilder::new()
                .user_echo("u2", None)
                .assistant_start("a2", "u2")
                .assistant_final("a2", "u2", "", &read, "tool_calls", None),
        );
        for _ in 0..2 {
            script.expect_send_err(ApiError::Http {
                status: 413,
                error_type: None,
                message: "too large".into(),
                retry_after: None,
            });
        }
        script.expect_send(SseBuilder::answer("u3", "a3", "Done"));
        let mut session = Session::start(script, None, false);
        session.turn("read a").await;
        assert!(session.result(1).1.contains("SUB-RULES"));
        session.input("read root rules");
        session.until(|e| matches!(e, Event::Error { .. })).await;
        let path = session.base.join("proj").join("sub").join("AGENTS.md");
        match replacement {
            Some(text) => write(&path, text),
            None => fs::remove_file(&path).unwrap(),
        }
        session.turn("continue").await;
        let message = session.user(session.script.sent().len() - 1);
        assert!(message.contains(&path.display().to_string()), "{message}");
        assert!(message.contains(replacement.unwrap_or("the file is gone")));
        session.stop().await;
    }
}

#[tokio::test]
async fn the_next_read_supplies_the_rules_after_an_unconfirmed_batch() {
    for interrupted in [false, true] {
        let script = ScriptedBackend::new();
        let read = [("c1", "read_file", r#"{"path":"sub/a.txt"}"#)];
        script.expect_create("conv-1").expect_send(
            SseBuilder::new()
                .user_echo("u1", None)
                .assistant_start("a1", "u1")
                .assistant_final("a1", "u1", "", &read, "tool_calls", None),
        );
        if interrupted {
            script.expect_send(ScriptedStream::new(Vec::<u8>::new()).hang());
        } else {
            // The first attempt and the closing attempt on the next input.
            for _ in 0..2 {
                script.expect_send_err(ApiError::Http {
                    status: 413,
                    error_type: None,
                    message: "too large".into(),
                    retry_after: None,
                });
            }
        }
        calls(&script, 2, "read_file", &json!({"path": "sub/AGENTS.md"}));
        let mut session = Session::start(script, None, false);
        session.input("read a");
        if interrupted {
            tokio::time::timeout(WAIT, async {
                while session.script.sent().len() < 2 || session.script.open_streams() == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            session.engine.ops.send(Op::Interrupt).unwrap();
            session.until(|e| matches!(e, Event::TurnInterrupted)).await;
        } else {
            session.until(|e| matches!(e, Event::Error { .. })).await;
        }
        assert!(session.result(1).1.contains("SUB-RULES"));
        session.turn("read rules").await;
        let (status, content) = session.result(session.script.sent().len() - 1);
        assert_eq!(status, ToolStatus::Ok);
        assert!(content.starts_with("1\tSUB-RULES"), "{content}");
        assert_eq!(content.matches("SUB-RULES").count(), 1);
        session.stop().await;
    }
}

#[tokio::test]
async fn a_batch_cut_keeps_nested_rules_and_every_line_they_refer_to() {
    for path in ["sub/a.txt", "sub/AGENTS.md"] {
        let ids: Vec<_> = (0..12).map(|i| format!("read-{i}")).collect();
        let first = json!({"path": path}).to_string();
        let other = r#"{"path":"large.txt"}"#;
        let calls: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let args = if i == 0 { first.as_str() } else { other };
                (id.as_str(), "read_file", args)
            })
            .collect();
        let mut reply = SseBuilder::new();
        let mut parent = "a1".to_owned();
        for id in &ids {
            let uuid = format!("echo-{id}");
            reply = reply.tool_message(&uuid, &parent, id, "read_file", "ok", None);
            parent = uuid;
        }
        let script = ScriptedBackend::new();
        script
            .expect_create("conv-1")
            .expect_send(
                SseBuilder::new()
                    .user_echo("u1", None)
                    .assistant_start("a1", "u1")
                    .assistant_final("a1", "u1", "", &calls, "tool_calls", None),
            )
            .expect_send(reply.assistant_start("a2", &parent).assistant_final(
                "a2",
                &parent,
                "Done",
                &[],
                "stop",
                None,
            ));
        let mut session = Session::start(script, None, false);
        let line = "Я".repeat(1400);
        let rules = [line.as_str(); 20].join("\n");
        write(&session.base.join("proj/sub/AGENTS.md"), &rules);
        write(&session.base.join("proj/large.txt"), &rules);
        write(
            &session.base.join("proj/sub/a.txt"),
            &rules.replace('Я', "Ф"),
        );
        session.turn("read").await;
        let sent = session.script.sent();
        assert!(serde_json::to_vec(&sent[1].1).unwrap().len() <= 512 * 1024);
        let OutgoingContent::ToolResults(results) = &sent[1].1.content else {
            panic!("expected tool results")
        };
        assert_eq!(results.len(), ids.len());
        assert!(results[1].content.as_deref().unwrap().contains("truncated"));
        let first = results[0].content.as_deref().unwrap();
        assert!(first.contains("project instructions of the directory"));
        if path == "sub/AGENTS.md" {
            assert!(first.contains("Apply lines 1-20 of the output above"));
            let numbered = (1..=20)
                .map(|n| format!("{n}\t{line}"))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(first.starts_with(&numbered));
        } else {
            assert!(first.contains("truncated"));
            assert!(first.ends_with(&rules));
        }
        session.stop().await;
    }
}

#[tokio::test]
async fn rules_are_live_and_come_with_the_first_file_of_a_directory() {
    let script = ScriptedBackend::new();
    script.expect_create("conv-1");
    let read = json!({"path": "sub/a.txt"});
    calls(&script, 1, "read_file", &read);
    calls(&script, 2, "read_file", &read);
    script.expect_send(SseBuilder::answer("u3", "a3", "Раз."));
    script.expect_send(SseBuilder::answer("u4", "a4", "Два."));
    let mut session = Session::start(script, None, false);
    let events = session.turn("прочитай").await;
    let (status, content) = session.result(1);
    assert_eq!(status, ToolStatus::Ok);
    assert!(content.contains("text of a"), "{content}");
    assert_eq!(content.matches("SUB-RULES").count(), 1, "{content}");
    let shown = events.iter().find_map(|e| match e {
        Event::ToolCallFinished { output_preview, .. } => Some(output_preview.clone()),
        _ => None,
    });
    assert!(!shown.unwrap().contains("SUB-RULES"), "not on the screen");

    session.turn("ещё раз").await;
    assert_eq!(session.user(2), "ещё раз", "nothing changed");
    assert!(!session.result(3).1.contains("SUB-RULES"), "only once");

    write(&session.base.join("proj/AGENTS.md"), "NEW-ROOT-RULES");
    session.turn("третий").await;
    let sent = session.user(4);
    assert!(sent.contains("NEW-ROOT-RULES"), "{sent}");
    assert!(!sent.contains("SUB-RULES"), "{sent}");
    assert!(sent.ends_with("</naparnik_env>\n\nтретий"), "{sent}");
    session.turn("четвёртый").await;
    assert_eq!(session.user(5), "четвёртый");
    session.stop().await;
}

/// A rewind to before a change of the rules: the model has the old ones there, so it gets all of
/// them again, the added directory too; the rules of a subdirectory come with its first file.
#[tokio::test]
async fn after_a_rewind_rules_and_directories_are_told_again() {
    let script = ScriptedBackend::new();
    script.expect_create("conv-1");
    let read = json!({"path": "sub/a.txt"});
    calls(&script, 1, "read_file", &read);
    script.expect_send(SseBuilder::answer("u2", "a2", "Раз."));
    calls(&script, 3, "read_file", &read);
    let mut session = Session::start(script, None, false);
    session.add("../lib").await;
    session.turn("прочитай").await;
    write(&session.base.join("proj/AGENTS.md"), "NEW-ROOT-RULES");
    session.turn("дальше").await;
    assert!(session.user(2).contains("NEW-ROOT-RULES"));
    let to = RewindPlace {
        conversation: "conv-1".into(),
        parent: Some("b1".into()),
        preamble: false,
    };
    let request = Request {
        message: 1,
        to: Some(to),
        files: Vec::new(),
    };
    let rewind = Op::Rewind(Box::new(request));
    session.engine.ops.send(rewind).unwrap();
    session.turn("иначе").await;
    let sent = session.user(3);
    assert!(sent.contains("NEW-ROOT-RULES"), "{sent}");
    let lib = shown_root(&session.base.join("lib"));
    assert!(sent.contains(&lib), "{sent}");
    assert!(session.result(4).1.contains("SUB-RULES"));
    session.stop().await;
}

/// A rewind of a resumed session to a place of its earlier run: the rules may have been others then,
/// so the model gets all of them, although nothing has changed since the resume.
#[tokio::test]
async fn after_a_resume_and_a_rewind_the_rules_are_told_again() {
    let script = ScriptedBackend::new();
    script.expect_get_conversation(Ok(()));
    script.expect_send(SseBuilder::answer("u1", "a1", "Раз."));
    script.expect_send(SseBuilder::answer("u2", "a2", "Два."));
    let mut session = Session::start(script, Some(Vec::new()), false);
    session.turn("дальше").await;
    assert!(session.user(0).contains("ROOT-RULES"));
    let to = RewindPlace {
        conversation: "conv-1".into(),
        parent: Some("earlier".into()),
        preamble: false,
    };
    let request = Request {
        message: 1,
        to: Some(to),
        files: Vec::new(),
    };
    let rewind = Op::Rewind(Box::new(request));
    session.engine.ops.send(rewind).unwrap();
    session.turn("иначе").await;
    let sent = session.user(1);
    assert!(sent.contains("ROOT-RULES"), "{sent}");
    session.stop().await;
}

/// Read without a question after `/add-dir`, named to the model once; its rules stay out.
#[tokio::test]
async fn an_added_directory_is_read_without_a_question() {
    let script = ScriptedBackend::new();
    script.expect_create("conv-1");
    calls(
        &script,
        1,
        "grep",
        &json!({"pattern": "text", "path": "../lib"}),
    );
    calls(
        &script,
        2,
        "read_file",
        &json!({"path": "../lib/src/b.txt"}),
    );
    let mut session = Session::start(script, None, false);
    for refused in ["no-such", "/", "sub"] {
        let answer = session.add(refused).await;
        assert!(
            matches!(answer, Event::Warning { .. }),
            "{refused}: {answer:?}"
        );
    }
    let answer = session.add("../lib").await;
    assert!(matches!(answer, Event::Notice { .. }), "{answer:?}");
    let events = session.turn("найди").await;
    let asked = |e: &Event| matches!(e, Event::ApprovalRequested { .. });
    assert!(!events.iter().any(asked), "{events:?}");
    let lib = shown_root(&session.base.join("lib"));
    assert!(session.user(0).contains(&lib), "{}", session.user(0));
    let (_, found) = session.result(1);
    assert!(found.contains("src/b.txt"), "{found}");
    session.turn("прочитай").await;
    assert_eq!(session.user(2), "прочитай");
    let (_, content) = session.result(3);
    assert!(content.contains("text of b") && !content.contains("LIB-RULES"));
    session.stop().await;
}

/// The directories of a resumed session: asked about at its first message.
#[tokio::test]
async fn a_resumed_session_asks_before_it_opens_the_directories() {
    for allow in [true, false] {
        let script = ScriptedBackend::new();
        script.expect_get_conversation(Ok(()));
        script.expect_send(SseBuilder::answer("u1", "a1", "Раз."));
        let mut session = Session::start(script, Some(vec!["lib".into()]), false);
        session.input("дальше");
        let asked = |e: &Event| matches!(e, Event::ApprovalRequested { .. });
        let question = session.until(asked).await.pop().unwrap();
        let Event::ApprovalRequested {
            request_id, kind, ..
        } = question
        else {
            unreachable!()
        };
        assert_eq!(kind, ApprovalKind::RestoreDirs);
        assert!(
            session
                .engine
                .policy
                .borrow()
                .guard()
                .extra_roots()
                .is_empty()
        );
        let decision = if allow {
            Decision::Allow
        } else {
            Decision::Deny { comment: None }
        };
        let answer = Op::Approval {
            request_id,
            decision,
        };
        session.engine.ops.send(answer).unwrap();
        session
            .until(|e| matches!(e, Event::TurnCompleted { .. }))
            .await;
        let open = session.engine.policy.borrow().guard().extra_roots().len();
        assert_eq!(open, usize::from(allow));
        session.stop().await;
    }
    // Nobody to ask: closed, with a warning.
    let script = ScriptedBackend::new();
    script.expect_get_conversation(Ok(()));
    script.expect_send(SseBuilder::answer("u1", "a1", "Раз."));
    let mut session = Session::start(script, Some(vec!["lib".into()]), true);
    let events = session.turn("дальше").await;
    let warned = |e: &Event| matches!(e, Event::Warning { message } if message.contains("add-dir"));
    assert!(events.iter().any(warned), "{events:?}");
    assert!(
        session
            .engine
            .policy
            .borrow()
            .guard()
            .extra_roots()
            .is_empty()
    );
    session.stop().await;
}

/// Hands out rights for an interrupted command, as on Windows, while the flag is set.
#[derive(Debug)]
struct BusyBackend(Arc<AtomicBool>);

impl SandboxBackend for BusyBackend {
    fn name(&self) -> &'static str {
        "busy"
    }

    fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
        Availability::Available
    }

    fn wrap(&self, _policy: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError> {
        Ok(argv.to_vec())
    }

    fn is_busy(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// While the sandbox is at work a directory is refused at once, for the file tools too; afterwards
/// it is added.
#[tokio::test]
async fn a_directory_is_not_added_while_the_sandbox_is_busy() {
    let busy = Arc::new(AtomicBool::new(true));
    let sandbox = CommandSandbox::new(
        SandboxMode::Auto,
        SandboxPolicy::default(),
        Arc::new(BusyBackend(Arc::clone(&busy))),
        &naparnik_tools::command::SystemProbeRunner,
    );
    let mut session = Session::start_in(ScriptedBackend::new(), None, false, sandbox);
    let refused = session.add("../lib").await;
    let Event::Warning { message } = &refused else {
        unreachable!("{refused:?}");
    };
    assert!(message.contains("права ещё раздаются"), "{message}");
    busy.store(false, Ordering::SeqCst);
    let added = session.add("../lib").await;
    assert!(matches!(added, Event::Notice { .. }), "{added:?}");
    session.stop().await;
}

/// Cannot open the directory to commands while the flag is set.
#[derive(Debug)]
struct FailingBackend(Arc<AtomicBool>);

impl SandboxBackend for FailingBackend {
    fn name(&self) -> &'static str {
        "failing"
    }

    fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
        Availability::Available
    }

    fn wrap(&self, _policy: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError> {
        Ok(argv.to_vec())
    }

    fn policy_changed(&self, _policy: &SandboxPolicy) -> Result<(), SandboxError> {
        if self.0.load(Ordering::SeqCst) {
            return Err(SandboxError::Other("нет прав".to_owned()));
        }
        Ok(())
    }
}

/// A directory the sandbox cannot open is not added for the file tools either, and the user reads
/// why; it can be added later.
#[tokio::test]
async fn a_directory_the_sandbox_cannot_open_is_not_added() {
    let fails = Arc::new(AtomicBool::new(true));
    let sandbox = CommandSandbox::new(
        SandboxMode::Auto,
        SandboxPolicy::default(),
        Arc::new(FailingBackend(Arc::clone(&fails))),
        &naparnik_tools::command::SystemProbeRunner,
    );
    let mut session = Session::start_in(ScriptedBackend::new(), None, false, sandbox);
    let refused = session.add("../lib").await;
    let Event::Warning { message } = &refused else {
        unreachable!("{refused:?}");
    };
    assert!(message.contains("не добавлен: нет прав"), "{message}");
    fails.store(false, Ordering::SeqCst);
    // Not "already added".
    let added = session.add("../lib").await;
    assert!(matches!(added, Event::Notice { .. }), "{added:?}");
    session.stop().await;
}
