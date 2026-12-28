//! Run agents: real commands in the project itself, which is no git repository.

#![cfg(test)]

use std::path::Path;

use naparnik_core::sandbox::{SandboxPolicy, UnavailableBackend};
use naparnik_core::{config::SandboxMode, protocol::CallStatus};
use naparnik_tools::command::SystemProbeRunner;

use super::code::{calls, coder, command, git};
use super::*;

pub(super) fn runner(id: &str, task: &str) -> (String, String, String) {
    let args = json!({"title": format!("T-{task}"), "task": task, "role": "run"});
    call(id, "run_agent", &args)
}

/// One run agent with these replies.
pub(super) fn one_runner(agent: Vec<Reply>) -> Fake {
    let parent = vec![calls(vec![runner("c1", "task-1")]), say("Итог.")];
    Fake::new(vec![(PARENT, parent), ("task-1", agent)])
}

#[tokio::test]
async fn a_run_agent_reports_an_unavailable_mcp_tool() {
    let request = calls(vec![call("s1", "mcp__demo__lookup", &json!({}))]);
    let options = Options {
        confirmations: Confirmations::SkipAll,
        ..Options::default()
    };
    let mut session = Session::start(one_runner(vec![request, say("Готово.")]), &options);
    assert_eq!(questions(&session.turn().await), 0);
    let reply = &session.fake.results("task-1", 0)[0];
    assert_eq!(reply.status, ToolStatus::Error);
    assert!(text_of(reply).contains("no longer available"));
    session.cleaned_up(&["conv-2"]).await;
}

#[tokio::test]
async fn three_agents_run_commands_without_git() {
    let agent = |n: u32| {
        let script = format!("echo out-{n} > made-{n}.txt; echo out-{n}");
        vec![
            calls(vec![command("x1", &script)]),
            say(&format!("answer-{n}")),
        ]
    };
    let starts = [1, 2, 3].map(|n| runner(&format!("c{n}"), &format!("task-{n}")));
    let fake = Fake::new(vec![
        (PARENT, vec![calls(starts.into()), say("Итог.")]),
        ("task-1", agent(1)),
        ("task-2", agent(2)),
        ("task-3", agent(3)),
    ]);
    let mut session = Session::start(fake, &asking());
    for n in 1..=3 {
        let asked = session.asked(Decision::Allow).await;
        assert_eq!(asked.summary, format!("run: T-task-{n}"));
        assert_eq!(asked.preview, Some(format!("task-{n}")));
    }
    // The agents ask in any order, each about its own command.
    let mut asked = Vec::new();
    for _ in 1..=3 {
        let question = session.asked(Decision::Allow).await;
        assert_eq!(question.risk, Some(Risk::Execute));
        asked.push((question.reason, question.summary));
    }
    asked.sort();
    for (n, (reason, summary)) in (1..).zip(&asked) {
        let agent = format!("агент \"T-task-{n}\", run_command");
        assert!(reason.starts_with(&agent), "{reason}");
        assert!(summary.ends_with(&format!("echo out-{n}")), "{summary}");
    }
    let events = session.turn().await;
    assert_eq!(questions(&events), 0, "{events:?}");

    for (n, result) in (1..).zip(session.fake.results(PARENT, 0)) {
        let text = text_of(&result);
        assert_eq!(result.status, ToolStatus::Ok, "{text}");
        assert!(
            text.contains(&format!("(run: T-task-{n})\nStatus: done\nCommand: ")),
            "{text}"
        );
        assert!(text.contains(" -> exit code: 0\n"), "{text}");
        assert!(text.ends_with(&format!("answer-{n}")), "{text}");
        let seen = session.fake.results(&format!("task-{n}"), 0).remove(0);
        assert!(text_of(&seen).contains(&format!("out-{n}")), "{seen:?}");
        // In the project itself, not in a copy.
        assert!(session.root().join(format!("made-{n}.txt")).exists());
        let progress = progress_of(&events, &format!("c{n}"));
        let last = "готово, команд: 1";
        assert_eq!(progress.last().map(String::as_str), Some(last));
    }

    // It knows its role, and can neither edit nor start agents.
    let first = &session.fake.sent("task-1")[0];
    let OutgoingContent::Text(sent) = &first.content else {
        panic!("{first:?}")
    };
    assert!(sent.contains(model_text::RUN_INSTRUCTION), "{sent}");
    let tools: Vec<&str> = first.tools.iter().map(|t| t.name.as_str()).collect();
    let reading = ["read_file", "list_dir", "glob", "grep"];
    assert_eq!(tools[..4], reading);
    assert_eq!(tools[4..], ["run_command", "command_output"]);
    session.cleaned_up(&["conv-2", "conv-3", "conv-4"]).await;
}

#[tokio::test]
async fn agent_permissions_do_not_include_the_upload_consent_file() {
    let options = Options {
        confirmations: Confirmations::SkipAll,
        consent: Some(AgentConsent::WithoutSandbox),
        ..Options::default()
    };
    let line = "echo test > attachment-consent.toml";
    let agent = vec![calls(vec![command("x1", line)]), say("Готово.")];
    let mut session = Session::start(one_runner(agent), &options);
    assert_eq!(questions(&session.turn().await), 0);
    let refused = session.fake.results("task-1", 0).remove(0);
    assert_eq!(refused.status, ToolStatus::Rejected, "{refused:?}");
    assert!(!session.root().join("attachment-consent.toml").exists());
}

#[tokio::test]
async fn commands_sharing_an_id_have_their_own_exit_codes() {
    let commands = calls(vec![
        command("x1", "exit 3"),
        command("x1", "echo no"),
        command("x1", "exit 7"),
    ]);
    let agent = vec![commands, say("Готово.")];
    let options = Options {
        rules: PermissionRules {
            deny: vec!["run_command(echo *)".into()],
            ..PermissionRules::default()
        },
        ..Options::default()
    };
    let mut session = Session::start(one_runner(agent), &options);
    session.turn().await;
    let result = result(&session);
    let report = text_of(&result);
    let expected = "Command: exit 3 -> exit code: 3\nCommand: echo no -> no exit code: refused";
    assert!(report.contains(expected), "{report}");
    assert!(
        report.contains("Command: exit 7 -> exit code: 7"),
        "{report}"
    );
}

#[tokio::test]
async fn the_report_has_the_exit_codes_and_deny_rules_hold() {
    let agent = vec![
        calls(vec![command("x1", "exit 3"), command("x2", "echo no")]),
        say("Всё прошло."),
    ];
    let options = Options {
        rules: PermissionRules {
            deny: vec!["run_command(echo *)".into()],
            ..PermissionRules::default()
        },
        ..Options::default()
    };
    let mut session = Session::start(one_runner(agent), &options);
    assert_eq!(questions(&session.turn().await), 0);
    let ran = session.fake.results("task-1", 0);
    assert_eq!(ran[0].status, ToolStatus::Ok);
    assert_eq!(ran[1].status, ToolStatus::Rejected);
    let result = result(&session);
    let text = text_of(&result);
    let report = "Command: exit 3 -> exit code: 3\nCommand: echo no -> no exit code: refused";
    assert!(text.contains(report), "{text}");

    let mut session = Session::start(one_runner(vec![say("Сделал.")]), &Options::default());
    session.turn().await;
    let result = super::result(&session);
    assert!(
        text_of(&result).contains(model_text::NOTHING_RUN),
        "{result:?}"
    );
}

/// The session's hooks are there for the calls of agents, and know whose they are.
#[cfg(unix)]
#[tokio::test]
async fn a_hook_refuses_a_command_of_an_agent() {
    use naparnik_core::config::SettingsLayer;
    let settings = r#"
        [[hooks]]
        event = "before_tool"
        tool = "run_command"
        command = ["sh", "-c", "grep -q '\"agent\":\"run\"' && echo no >&2 && exit 2"]
    "#;
    let hooks = SettingsLayer::parse(settings).unwrap().hooks.unwrap();
    let options = Options {
        hooks: naparnik_tools::Hooks::new(&hooks, naparnik_tools::HookTrust::default(), "s1"),
        ..Options::default()
    };
    let agent = vec![calls(vec![command("x1", "echo out")]), say("Нельзя.")];
    let mut session = Session::start(one_runner(agent), &options);
    session.turn().await;
    let ran = session.fake.results("task-1", 0).remove(0);
    assert_eq!(ran.status, ToolStatus::Rejected);
    assert!(text_of(&ran).ends_with("refused this call: no"), "{ran:?}");
}

#[tokio::test]
async fn plan_mode_refuses_the_roles_that_run_commands() {
    let plan = Options {
        mode: PermissionMode::Plan,
        ..Options::default()
    };
    let parent = calls(vec![runner("c1", "task-1"), coder("c2", "task-1")]);
    let fake = Fake::new(vec![(PARENT, vec![parent, say("Итог.")])]);
    let mut session = Session::start(fake, &plan);
    assert_eq!(questions(&session.turn().await), 0);
    for refused in session.fake.results(PARENT, 0) {
        assert_eq!(refused.status, ToolStatus::Rejected, "{refused:?}");
    }
    assert_eq!(session.fake.server().created, 1);
}

/// The sandbox is the session's: where it is required and missing, no command starts.
#[tokio::test]
async fn commands_go_through_the_sandbox_of_the_session() {
    let backend = UnavailableBackend {
        reason: "нет".to_owned(),
    };
    let sandbox = CommandSandbox::new(
        SandboxMode::Required,
        SandboxPolicy::default(),
        Arc::new(backend),
        &SystemProbeRunner,
    );
    let options = Options {
        sandbox: Arc::new(sandbox),
        ..Options::default()
    };
    let script = "echo x > made.txt";
    let agent = vec![calls(vec![command("x1", script)]), say("Сделал.")];
    let mut session = Session::start(one_runner(agent), &options);
    session.turn().await;
    let refused = session.fake.results("task-1", 0).remove(0);
    assert_eq!(refused.status, ToolStatus::Error, "{refused:?}");
    assert!(!session.root().join("made.txt").exists());
}

/// A command whose child process writes to `beat.txt` for half a minute.
fn heartbeat() -> &'static str {
    if cfg!(windows) {
        "powershell -NoProfile -Command \
         'foreach ($i in 1..300) { Add-Content beat.txt x; Start-Sleep -Milliseconds 100 }'"
    } else {
        "sh -c 'i=0; while [ $i -lt 300 ]; do echo x >> beat.txt; i=$((i+1)); sleep 0.1; done' & \
         wait"
    }
}

fn size(file: &Path) -> u64 {
    std::fs::metadata(file).map_or(0, |meta| meta.len())
}

#[tokio::test]
async fn an_interrupt_stops_the_command_with_its_children() {
    for op in [Op::Interrupt, Op::Shutdown] {
        let agent = vec![calls(vec![command("x1", heartbeat())])];
        let mut session = Session::start(one_runner(agent), &Options::default());
        let beat = session.root().join("beat.txt");
        let deadline = tokio::time::Instant::now() + 2 * WAIT;
        while size(&beat) == 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the command did not start"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        session.op(op);
        let events = session.turn().await;
        assert_eq!(events.last(), Some(&Event::TurnInterrupted));
        session.cleaned_up(&["conv-2"]).await;
        let mut before = size(&beat);
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let now = size(&beat);
            if now == before {
                break;
            }
            before = now;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(size(&beat), before, "the child of the command still runs");
    }
}

/// The roles and their description in the schema of `run_agent` in message `n` of the parent.
fn offered(session: &Session, n: usize) -> (Vec<String>, String) {
    let sent = session.fake.sent(PARENT);
    let tool = sent[n].tools.iter().find(|tool| tool.name == "run_agent");
    let role = &tool.unwrap().parameters["properties"]["role"];
    let names = role["enum"].as_array().unwrap().iter();
    let names = names.map(|name| name.as_str().unwrap().to_owned());
    (
        names.collect(),
        role["description"].as_str().unwrap().to_owned(),
    )
}

#[tokio::test]
async fn the_code_role_is_offered_once_there_is_a_commit() {
    let replies = ["Раз.", "Два.", "Три."].map(say);
    let fake = Fake::new(vec![(PARENT, replies.into())]);
    let mut session = Session::start(fake, &Options::default());
    session.turn().await;
    let root = session.root();
    let again = || Op::UserInput {
        text: format!("{PARENT}: ещё"),
    };
    git(&root, &["init", "-q"]);
    session.op(again());
    session.turn().await;
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "first"]);
    session.op(again());
    session.turn().await;

    for n in [0, 1] {
        let (names, description) = offered(&session, n);
        assert_eq!(names, ["research", "run"]);
        assert!(
            description.ends_with(model_text::NO_CODE_ROLE),
            "{description}"
        );
    }
    let (names, description) = offered(&session, 2);
    assert_eq!(names, ["research", "run", "code"]);
    assert!(
        description.ends_with(model_text::CODE_ROLE),
        "{description}"
    );
    // Looking leaves nothing behind.
    assert!(!session.tmp.path().join("data/agents").exists());
}

/// A refused start is shown as an error of the call, as any other.
#[tokio::test]
async fn a_refused_start_is_an_error_on_the_screen() {
    let fake = Fake::new(vec![(
        PARENT,
        vec![calls(vec![coder("c1", "task-1")]), say("Итог.")],
    )]);
    let mut session = Session::start(fake, &Options::default());
    let events = session.turn().await;
    let failed = |e: &Event| {
        matches!(e, Event::ToolCallFinished { call_id, status: CallStatus::Error, .. }
            if call_id == "c1")
    };
    assert!(events.iter().any(failed), "{events:?}");
    assert!(progress_of(&events, "c1").is_empty(), "{events:?}");
}
