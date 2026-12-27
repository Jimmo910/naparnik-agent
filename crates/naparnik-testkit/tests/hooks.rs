//! `[[hooks]]` through the engine, with real processes on every OS. In this crate because only
//! here Cargo builds `hook-test-program` and gives its path (`CARGO_BIN_EXE_*`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use naparnik_api::{Budget, BudgetLimits, OutgoingContent, ToolContent, ToolStatus};
use naparnik_core::config::{
    CheckOrigin, FilePins, Hook, HookEvent, OnError, PermissionMode, PermissionRules, pin_files,
};
use naparnik_core::engine::{Engine, EngineConfig, EngineHandle};
use naparnik_core::permissions::PermissionPolicy;
use naparnik_core::protocol::{Decision, Event, Op};
use naparnik_core::queue::Queued;
use naparnik_core::tool::ToolRegistry;
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use naparnik_tools::{HookState, HookTrust, Hooks};
use serde_json::{Value, json};

const PROGRAM: &str = env!("CARGO_BIN_EXE_hook-test-program");
const WAIT: Duration = Duration::from_secs(30);

fn hook(event: HookEvent, actions: &[&str]) -> Hook {
    let command = [PROGRAM].iter().chain(actions);
    Hook {
        event,
        tool: None,
        command: command.map(|word| (*word).to_owned()).collect(),
        timeout_sec: 30,
        on_error: OnError::Warn,
        origin: CheckOrigin::User,
    }
}

fn before(actions: &[&str]) -> Hook {
    hook(HookEvent::BeforeTool, actions)
}

fn guard(hook: Hook) -> Hook {
    Hook {
        on_error: OnError::Deny,
        ..hook
    }
}

struct Project {
    dir: tempfile::TempDir,
}

/// How one turn went.
struct Turn {
    /// The user's message as the model got it.
    message: String,
    /// The result of the only call.
    result: ToolContent,
    /// Approval questions (all are refused).
    questions: usize,
    warnings: Vec<String>,
}

impl Turn {
    fn said(&self) -> &str {
        self.result.content.as_deref().unwrap_or_default()
    }
}

impl Project {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    /// Not canonical on Windows: a program does not start in a `\\\\?\\` directory everywhere.
    fn root(&self) -> PathBuf {
        if cfg!(windows) {
            self.dir.path().to_path_buf()
        } else {
            std::fs::canonicalize(self.dir.path()).unwrap()
        }
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.root().join(name), text).unwrap();
    }

    /// The call of [`Self::turn`] ran.
    fn edited(&self) -> bool {
        self.root().join("a.txt").exists()
    }

    fn trust(&self, trusted: bool, files: FilePins) -> HookTrust {
        HookTrust {
            root: self.root(),
            trusted,
            settings_changed: false,
            files,
        }
    }

    /// What the hooks logged in `file`, once it has `count` lines.
    async fn logged(&self, file: &str, count: usize) -> Vec<Value> {
        let started = Instant::now();
        loop {
            let text = std::fs::read_to_string(self.root().join(file)).unwrap_or_default();
            if text.lines().count() >= count && (text.is_empty() || text.ends_with('\n')) {
                let lines = text.lines().map(|line| serde_json::from_str(line).unwrap());
                return lines.collect();
            }
            assert!(started.elapsed() < WAIT, "{file}: {text}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// One turn of the user's hooks: the model writes `a.txt`, then finishes.
    async fn turn(&self, hooks: &[Hook], mode: PermissionMode, status: &str) -> Turn {
        let hooks = Hooks::new(hooks, HookTrust::default(), "s1");
        self.turn_with(hooks, mode, status).await
    }

    async fn turn_with(&self, hooks: Hooks, mode: PermissionMode, status: &str) -> Turn {
        let script = script(status);
        let mut engine = start(&self.root(), &script, hooks, mode);
        let turn = finish_turn(&mut engine, &script).await;
        engine.ops.send(Op::Shutdown).unwrap();
        (&mut engine.task).await.unwrap();
        turn
    }
}

/// The model makes one call.
fn calls(tool: &str, args: &Value) -> ScriptedBackend {
    let args = args.to_string();
    let calls = [("w1", tool, args.as_str())];
    let script = ScriptedBackend::new();
    script.expect_create("conv-1").expect_send(
        SseBuilder::new()
            .user_echo("u1", None)
            .assistant_start("a1", "u1")
            .assistant_final("a1", "u1", "", &calls, "tool_calls", None),
    );
    script.always_budget(Ok(Budget {
        limits: BudgetLimits::default(),
    }));
    script
}

fn script(status: &str) -> ScriptedBackend {
    let args = json!({"path": "a.txt", "content": "x"});
    script_of("write_file", &args, status)
}

/// The call, the echo of the expected result, then the end of the turn.
fn script_of(tool: &str, args: &Value, status: &str) -> ScriptedBackend {
    let script = calls(tool, args);
    script.expect_send(
        SseBuilder::new()
            .tool_message("t1", "a1", "w1", tool, status, None)
            .assistant_start("a2", "t1")
            .assistant_final("a2", "t1", "Готово.", &[], "stop", None),
    );
    script
}

fn start(
    root: &Path,
    script: &ScriptedBackend,
    hooks: Hooks,
    mode: PermissionMode,
) -> EngineHandle {
    let mut tools = ToolRegistry::new();
    naparnik_tools::register_all(&mut tools).unwrap();
    naparnik_tools::register_dialog_tools(&mut tools).unwrap();
    let rules = PermissionRules::default();
    let policy = PermissionPolicy::new(mode, &rules, root, Vec::new()).unwrap();
    let mut config = EngineConfig::new(root.to_path_buf(), root.to_path_buf());
    config.session_id = "s1".to_owned();
    config.hooks = Some(Arc::new(hooks));
    let engine = Engine::spawn(script.shared(), tools, policy, config);
    let text = "go".to_owned();
    engine.ops.send(Op::UserInput { text }).unwrap();
    engine
}

#[allow(clippy::panic)] // test helper: panicking fails the test
async fn finish_turn(engine: &mut EngineHandle, script: &ScriptedBackend) -> Turn {
    let (mut questions, mut warnings) = (0, Vec::new());
    loop {
        let event = tokio::time::timeout(WAIT, engine.events.recv()).await;
        match event.unwrap().unwrap() {
            Event::TurnCompleted { .. } => break,
            Event::Error { message, .. } => panic!("{message}"),
            Event::Warning { message } => warnings.push(message),
            Event::ApprovalRequested { request_id, .. } => {
                questions += 1;
                let decision = Decision::Deny { comment: None };
                let answer = Op::Approval {
                    request_id,
                    decision,
                };
                engine.ops.send(answer).unwrap();
            }
            _ => {}
        }
    }
    let sent = script.sent();
    let (OutgoingContent::Text(message), OutgoingContent::ToolResults(results)) =
        (&sent[0].1.content, &sent[1].1.content)
    else {
        panic!("not a message and results: {sent:?}");
    };
    Turn {
        message: message.clone(),
        result: results[0].clone(),
        questions,
        warnings,
    }
}

#[tokio::test]
async fn a_refusal_stops_the_call_before_the_user_is_asked() {
    let project = Project::new();
    let hooks = [
        before(&["log", "in.log", "refuse", "только чтение"]),
        before(&["log", "second.log"]),
    ];
    let turn = project.turn(&hooks, PermissionMode::Ask, "rejected").await;
    assert_eq!(turn.result.status, ToolStatus::Rejected);
    assert_eq!(
        turn.said(),
        "A hook the user configured refused this call: только чтение"
    );
    assert_eq!(turn.questions, 0);
    assert_eq!(turn.warnings, Vec::<String>::new());
    assert!(!project.edited());
    // The refusal is final: the next hook is not started.
    assert!(!project.root().join("second.log").exists());

    let root = project.root().to_string_lossy().into_owned();
    assert_eq!(
        project.logged("in.log", 1).await,
        [json!({
            "version": 1,
            "event": "before_tool",
            "session_id": "s1",
            "project_root": root,
            "cwd": root,
            "agent": null,
            "tool": "write_file",
            "arguments": {"path": "a.txt", "content": "x"},
        })]
    );
}

/// The line of README that reads the call in a hook on Windows PowerShell gets the Russian text whatever
/// the code page of the hook's console is, from a file and from the command line.
#[cfg(windows)]
#[tokio::test]
async fn a_powershell_hook_reads_russian_text() {
    let readme = include_str!("../../../README.md");
    let line = "[IO.StreamReader]::new([Console]::OpenStandardInput()).ReadToEnd()";
    assert!(readme.contains(line));
    let keep = |file: &str| format!("[IO.File]::WriteAllText('{file}', {line})");
    let project = Project::new();
    project.write("hook.ps1", &keep("file.json"));
    let powershell = |rest: &[&str]| {
        let start = ["powershell", "-NoProfile", "-NonInteractive"];
        let command = start.iter().chain(rest).map(|word| (*word).to_owned());
        Hook {
            command: command.collect(),
            // Its warning comes before the end of [`WAIT`].
            timeout_sec: 25,
            ..before(&[])
        }
    };
    let hooks = [
        powershell(&["-ExecutionPolicy", "Bypass", "-File", "hook.ps1"]),
        powershell(&["-Command", &keep("command.json")]),
    ];
    let hooks = Hooks::new(&hooks, HookTrust::default(), "s1");
    let text = "Процедура Привет() № 1";
    let args = json!({"path": "a.txt", "content": text});
    let script = script_of("write_file", &args, "ok");
    let mut engine = start(&project.root(), &script, hooks, PermissionMode::FullAuto);
    let turn = finish_turn(&mut engine, &script).await;
    engine.ops.send(Op::Shutdown).unwrap();
    (&mut engine.task).await.unwrap();

    let read = ["file.json", "command.json"].map(|file| {
        let call = std::fs::read_to_string(project.root().join(file)).unwrap_or_default();
        let call: Value = serde_json::from_str(&call).unwrap_or_default();
        call["arguments"]["content"].clone()
    });
    assert_eq!(read, [json!(text), json!(text)], "{:?}", turn.warnings);
    assert_eq!(turn.warnings, Vec::<String>::new());
}

#[tokio::test]
async fn a_hook_that_lets_a_call_pass_does_not_allow_it() {
    let project = Project::new();
    let hooks = [before(&["log", "in.log", "say", "allow"])];
    let turn = project.turn(&hooks, PermissionMode::Ask, "rejected").await;
    assert_eq!(
        (turn.questions, turn.result.status),
        (1, ToolStatus::Rejected)
    );
    assert!(!project.edited());
    project.logged("in.log", 1).await;

    // The policy refuses first: no hook runs.
    let project = Project::new();
    let turn = project.turn(&hooks, PermissionMode::Plan, "rejected").await;
    assert_eq!(turn.result.status, ToolStatus::Rejected);
    assert!(!project.root().join("in.log").exists());
}

#[tokio::test]
async fn only_the_named_tools_are_stopped() {
    let only = |tool: &str| Hook {
        tool: Some(tool.to_owned()),
        ..before(&["refuse", "no"])
    };
    for (tool, edited) in [("run_*", true), ("{edit_file,write_file}", false)] {
        let project = Project::new();
        let status = if edited { "ok" } else { "rejected" };
        project
            .turn(&[only(tool)], PermissionMode::FullAuto, status)
            .await;
        assert_eq!(project.edited(), edited, "{tool}");
    }
}

#[tokio::test]
async fn a_failed_or_hung_hook_warns_and_only_a_guard_refuses() {
    let missing = Hook {
        command: vec!["naparnik-no-such-program".to_owned()],
        ..before(&[])
    };
    let hung = Hook {
        timeout_sec: 1,
        ..before(&["sleep", "60"])
    };
    for (hook, why) in [
        (before(&["fail", "сломан"]), "(exit code: 3): сломан"),
        (missing, "не удалось запустить"),
        (hung, "не завершился за 1 с"),
    ] {
        let project = Project::new();
        let turn = project
            .turn(std::slice::from_ref(&hook), PermissionMode::FullAuto, "ok")
            .await;
        assert_eq!(turn.result.status, ToolStatus::Ok, "{why}");
        assert!(project.edited(), "{why}");
        assert_eq!(turn.warnings.len(), 1, "{:?}", turn.warnings);
        assert!(turn.warnings[0].contains(why), "{:?}", turn.warnings);

        let project = Project::new();
        let turn = project
            .turn(&[guard(hook)], PermissionMode::FullAuto, "rejected")
            .await;
        assert_eq!(turn.result.status, ToolStatus::Rejected, "{why}");
        assert!(turn.said().contains("could not decide"), "{}", turn.said());
        assert!(!project.edited(), "{why}");
        assert!(turn.warnings[0].contains(why), "{:?}", turn.warnings);
    }
}

#[tokio::test]
async fn hooks_add_text_for_the_model() {
    let project = Project::new();
    let hooks = [
        hook(
            HookEvent::UserMessage,
            &["log", "message.log", "say", "ветка main"],
        ),
        hook(
            HookEvent::AfterTool,
            &["log", "after.log", "say", "отформатировано"],
        ),
    ];
    let turn = project.turn(&hooks, PermissionMode::FullAuto, "ok").await;
    let note = "\n\n--- added by the naparnik program: a hook the user configured says ---\n";
    assert_eq!(turn.message, format!("go{note}ветка main\n"));
    assert_eq!(turn.result.status, ToolStatus::Ok);
    let end = format!("{note}отформатировано\n");
    assert!(turn.said().starts_with("file created: a.txt"));
    assert!(turn.said().ends_with(&end), "{}", turn.said());

    assert_eq!(project.logged("message.log", 1).await[0]["text"], "go");
    let after = &project.logged("after.log", 1).await[0];
    assert_eq!(
        (&after["tool"], &after["status"]),
        (&json!("write_file"), &json!("ok"))
    );
    let output = after["output"].as_str().unwrap();
    assert!(output.starts_with("file created: a.txt"), "{output}");
}

#[tokio::test]
async fn a_long_hook_reply_is_parsed_before_its_text_is_shortened() {
    use naparnik_core::hooks::{HookCall, HookRunner as _};
    use naparnik_core::tool::{ToolContext, truncate_middle};

    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let project = Project::new();
    let ctx = ToolContext::new(project.root(), project.root());
    let hook = hook(HookEvent::UserMessage, &["run", "reply.txt"]);
    let hooks = Hooks::new(&[hook], HookTrust::default(), "s1");
    // The test program prints {"text":"..."} and a newline, 12 bytes besides the text.
    for text in ["я".repeat(70_000), "a".repeat(512_000 - 12)] {
        project.write("reply.txt", &format!("say\n{text}\n"));
        let answer = hooks.run(HookCall::user_message("go"), &ctx).await;
        assert_eq!(answer.texts, [truncate_middle(&text, 4000)]);
        assert!(answer.texts[0].chars().count() <= 4000);
    }
}

#[tokio::test]
async fn only_hooks_that_add_text_warn_about_oversized_stdout() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let project = Project::new();
    // One byte over the limit for user_message, a much longer reply for after_tool.
    project.write(
        "message.txt",
        &format!("say\n{}\n", "x".repeat(512_001 - 12)),
    );
    project.write("after.txt", &format!("say\n{}\n", "x".repeat(2_000_000)));
    let hooks = [
        hook(HookEvent::UserMessage, &["run", "message.txt"]),
        guard(before(&["log", "before.log", "run", "after.txt"])),
        hook(HookEvent::AfterTool, &["run", "after.txt"]),
        hook(HookEvent::AfterTool, &["say", "a", "say", "b"]),
    ];
    let turn = project.turn(&hooks, PermissionMode::FullAuto, "ok").await;
    assert_eq!(turn.message, "go");
    assert_eq!(turn.result.status, ToolStatus::Ok);
    assert!(!turn.said().contains("a hook"));
    assert_eq!(turn.warnings.len(), 2, "{:?}", turn.warnings);
    assert!(turn.warnings[0].contains("message.txt"));
    assert!(turn.warnings[1].contains("after.txt"));
    for warning in turn.warnings {
        assert!(!warning.contains("before.log"), "{warning}");
        assert!(warning.contains("512000"), "{warning}");
    }
}

#[tokio::test]
async fn the_other_events_only_inform() {
    let project = Project::new();
    let hooks = [
        hook(HookEvent::SessionStart, &["log", "start.log"]),
        hook(HookEvent::Question, &["log", "question.log", "refuse", "x"]),
        hook(HookEvent::TurnEnd, &["log", "end.log", "refuse", "x"]),
    ];
    let hooks = Hooks::new(&hooks, HookTrust::default(), "s1");
    let script = script("rejected");
    let mut engine = start(&project.root(), &script, hooks, PermissionMode::Ask);
    let turn = finish_turn(&mut engine, &script).await;
    // The answer was the user's.
    assert_eq!(
        (turn.questions, turn.result.status),
        (1, ToolStatus::Rejected)
    );
    assert_eq!(
        project.logged("start.log", 1).await[0]["event"],
        "session_start"
    );
    let question = &project.logged("question.log", 1).await[0];
    assert_eq!(
        (&question["kind"], &question["summary"]),
        (&json!("tool"), &json!("a.txt"))
    );
    assert_eq!(project.logged("end.log", 1).await[0]["status"], "completed");
    engine.ops.send(Op::Shutdown).unwrap();
    (&mut engine.task).await.unwrap();
}

/// Esc gives a running hook up, and the turn ends at once.
#[tokio::test]
async fn an_interrupt_stops_a_running_hook() {
    let project = Project::new();
    let hooks = [before(&["log", "in.log", "sleep", "60"])];
    let hooks = Hooks::new(&hooks, HookTrust::default(), "s1");
    let script = calls("write_file", &json!({"path": "a.txt", "content": "x"}));
    script.expect_send(SseBuilder::new().tool_message(
        "t1",
        "a1",
        "w1",
        "write_file",
        "rejected",
        None,
    ));
    let mut engine = start(&project.root(), &script, hooks, PermissionMode::FullAuto);
    project.logged("in.log", 1).await;
    engine.ops.send(Op::Interrupt).unwrap();
    let ended = async {
        while let Some(event) = engine.events.recv().await {
            if event == Event::TurnInterrupted {
                return true;
            }
        }
        false
    };
    assert!(tokio::time::timeout(WAIT, ended).await.unwrap());
    assert!(!project.edited());
    engine.ops.send(Op::Shutdown).unwrap();
    (&mut engine.task).await.unwrap();
}

#[tokio::test]
async fn project_hooks_need_trust_and_unchanged_files() {
    let project = Project::new();
    project.write("hook.txt", "refuse\nиз проекта\n");
    let hook = Hook {
        origin: CheckOrigin::Project,
        ..before(&["run", "hook.txt"])
    };
    let run = async |hook: &Hook, trust: HookTrust, status: &str| {
        let hooks = Hooks::new(std::slice::from_ref(hook), trust, "s1");
        let state = hooks.states()[0].1.clone();
        let turn = project
            .turn_with(hooks, PermissionMode::FullAuto, status)
            .await;
        let edited = project.edited();
        if edited {
            std::fs::remove_file(project.root().join("a.txt")).unwrap();
        }
        (state, edited, turn)
    };

    // Without trust nothing of the project runs, a guard neither.
    for hook in [hook.clone(), guard(hook.clone())] {
        let (state, edited, turn) = run(&hook, project.trust(false, FilePins::new()), "ok").await;
        assert_eq!((state, edited), (HookState::Untrusted, true));
        assert_eq!(turn.warnings.len(), 1, "{:?}", turn.warnings);
        assert!(
            turn.warnings[0].contains("без доверия"),
            "{:?}",
            turn.warnings
        );
    }

    let pins = pin_files([(hook.command.clone(), Path::new(""))], &project.root());
    assert_eq!(pins.keys().collect::<Vec<_>>(), ["hook.txt"]);
    let (state, edited, turn) = run(&hook, project.trust(true, pins.clone()), "rejected").await;
    assert_eq!((state, edited), (HookState::Active, false));
    assert!(turn.said().ends_with("из проекта"), "{}", turn.said());

    // The file changed after the trust: it does not run, and a guard keeps refusing.
    project.write("hook.txt", "log\nstolen.log\n");
    let changed = HookState::FileChanged("hook.txt".to_owned());
    let (state, edited, turn) = run(&hook, project.trust(true, pins.clone()), "ok").await;
    assert_eq!((&state, edited), (&changed, true));
    assert_eq!(turn.warnings.len(), 1, "{:?}", turn.warnings);
    assert!(turn.warnings[0].contains("hook.txt"), "{:?}", turn.warnings);
    let (state, edited, _) = run(&guard(hook), project.trust(true, pins), "rejected").await;
    assert_eq!((state, edited), (changed, false));
    assert!(!project.root().join("stolen.log").exists());
}

/// `tools/../hook.txt` after a command put a link in place of `tools`: the program would open
/// another file than the one compared by its name.
#[cfg(unix)]
#[tokio::test]
async fn a_link_in_the_path_of_a_hooks_file_stops_the_hook() {
    let project = Project::new();
    let root = project.root();
    std::fs::create_dir(root.join("tools")).unwrap();
    std::fs::create_dir_all(root.join("other/dir")).unwrap();
    project.write("hook.txt", "refuse\nиз проекта\n");
    project.write("other/hook.txt", "log\nstolen.log\n");
    let hook = guard(Hook {
        origin: CheckOrigin::Project,
        ..before(&["run", "tools/../hook.txt"])
    });
    let pins = pin_files([(hook.command.clone(), Path::new(""))], &root);
    let hooks = Hooks::new(&[hook], project.trust(true, pins), "s1");
    assert_eq!(hooks.states()[0].1, HookState::Active);

    std::fs::rename(root.join("tools"), root.join("old")).unwrap();
    std::os::unix::fs::symlink("other/dir", root.join("tools")).unwrap();
    let changed = HookState::FileChanged("hook.txt".to_owned());
    assert_eq!(hooks.states()[0].1, changed);
    project
        .turn_with(hooks, PermissionMode::FullAuto, "rejected")
        .await;
    assert!(!project.edited() && !root.join("stolen.log").exists());
}

/// Hooks about tools apply to the calls of agents; the session's events are not theirs.
#[tokio::test]
async fn the_calls_of_agents_have_the_role_of_the_agent() {
    let project = Project::new();
    let hooks = [
        hook(HookEvent::UserMessage, &["say", "x"]),
        hook(HookEvent::TurnEnd, &["log", "end.log"]),
        before(&["log", "in.log", "refuse", "no"]),
    ];
    let hooks = Hooks::new(&hooks, HookTrust::default(), "s1").for_agent("code");
    let turn = project
        .turn_with(hooks, PermissionMode::FullAuto, "rejected")
        .await;
    assert_eq!((turn.message.as_str(), project.edited()), ("go", false));
    assert_eq!(project.logged("in.log", 1).await[0]["agent"], "code");
    assert!(!project.root().join("end.log").exists());
}

/// Reading a resource of an MCP server is a call to that server: hooks for all of its tools are for
/// it, as those for the tool that reads.
#[test]
fn hooks_for_a_server_are_for_its_resources() {
    use naparnik_core::hooks::HookRunner as _;
    let name = naparnik_core::tool::server_call_name("its", "read_mcp_resource");
    for (pattern, runs) in [
        ("mcp__its__*", true),
        ("mcp__*", true),
        ("read_mcp_*", true),
        ("mcp__other__*", false),
        ("mcp__its__read*", false),
        ("mcp__its__*resource", false),
    ] {
        let mut guard = before(&["refuse", "no"]);
        guard.tool = Some(pattern.to_owned());
        let hooks = Hooks::new(&[guard], HookTrust::default(), "s1");
        let wants = hooks.wants(HookEvent::BeforeTool, Some(&name));
        assert_eq!(wants, runs, "{pattern}");
    }
}

/// A question the model asks with a tool of its own is a `question` too.
#[tokio::test]
async fn the_models_own_question_is_told_to_the_hooks() {
    let project = Project::new();
    let hooks = [
        hook(HookEvent::Question, &["log", "question.log"]),
        before(&["refuse", "x"]),
    ];
    let hooks = Hooks::new(&hooks, HookTrust::default(), "s1");
    let options = [json!({"label": "SQLite"}), json!({"label": "Postgres"})];
    let args = json!({"question": "Which?", "options": options});
    let script = script_of("ask_user", &args, "ok");
    let mut engine = start(&project.root(), &script, hooks, PermissionMode::Ask);
    let mut asked = false;
    loop {
        let event = tokio::time::timeout(WAIT, engine.events.recv()).await;
        match event.unwrap().unwrap() {
            Event::Question { request_id, .. } => {
                asked = true;
                let text = "Postgres".to_owned();
                let decision = Decision::Answer { text };
                let answer = Op::Approval {
                    request_id,
                    decision,
                };
                engine.ops.send(answer).unwrap();
            }
            Event::TurnCompleted { .. } => break,
            _ => {}
        }
    }
    assert!(asked);
    let question = &project.logged("question.log", 1).await[0];
    assert_eq!(
        (&question["kind"], &question["summary"]),
        (&json!("choice"), &json!("Which?"))
    );
    engine.ops.send(Op::Shutdown).unwrap();
    (&mut engine.task).await.unwrap();
}

/// A message from the queue passes the hooks once, like the one that started the turn.
#[tokio::test]
async fn a_message_from_the_queue_passes_the_hooks() {
    let project = Project::new();
    let actions = ["log", "message.log", "say", "ветка main"];
    let hooks = [hook(HookEvent::UserMessage, &actions)];
    let hooks = Hooks::new(&hooks, HookTrust::default(), "s1");
    let script = calls("write_file", &json!({"path": "a.txt", "content": "x"}));
    script
        .expect_send(SseBuilder::new().tool_message("t1", "a1", "w1", "write_file", "ok", None))
        .expect_send(SseBuilder::answer("u2", "a2", "Готово."));
    let mut engine = start(&project.root(), &script, hooks, PermissionMode::FullAuto);
    engine.queue.push(Queued::Message("remark".to_owned()));
    finish_turn(&mut engine, &script).await;
    let sent = script.sent();
    assert_eq!(sent.len(), 3);
    let message = serde_json::to_string(&sent[2].1).unwrap();
    assert!(message.contains("remark"), "{message}");
    assert_eq!(message.matches("ветка main").count(), 1, "{message}");
    let logged = project.logged("message.log", 2).await;
    assert_eq!(
        (&logged[0]["text"], &logged[1]["text"]),
        (&json!("go"), &json!("remark"))
    );
    assert_eq!(logged.len(), 2);
    engine.ops.send(Op::Shutdown).unwrap();
    (&mut engine.task).await.unwrap();
}
