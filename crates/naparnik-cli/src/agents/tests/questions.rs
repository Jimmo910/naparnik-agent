//! How often agents ask: "always" for all of them, one answer to the same question, and "finish and return what you have".

#![cfg(test)]

use super::code::{calls, coder, command, repository, write};
use super::run::{one_runner, runner};
use super::*;

const CALL: Option<AgentQuestion> = Some(AgentQuestion::Call { sandboxed: false });
const START: Option<AgentQuestion> = Some(AgentQuestion::Start { sandboxed: false });
const OTHER: Option<AgentQuestion> = Some(AgentQuestion::Other);

/// The rule that makes [`hold`] a question.
pub(super) fn held() -> PermissionRules {
    PermissionRules {
        ask: vec!["read_file(src/a.rs)".into()],
        ..PermissionRules::default()
    }
}

/// A call whose question no consent answers: it holds the agent while the test changes something.
pub(super) fn hold() -> Reply {
    read("h1", "src/a.rs")
}

fn echo(n: usize) -> Reply {
    calls(vec![command(&format!("x{n}"), &format!("echo {n}"))])
}

async fn check_waiting_start(options: &Options, op: Op) {
    let (mut session, gate) = three_with(options).await;
    session.op(op);
    gate.add_permits(1);
    let events = session
        .until(|e| {
            matches!(
                e,
                Event::ApprovalRequested { .. } | Event::TurnCompleted { .. }
            )
        })
        .await;
    let Some(Event::ApprovalRequested {
        request_id,
        call_id,
        agent,
        preview,
        ..
    }) = events.last()
    else {
        unreachable!("{events:?}");
    };
    assert_eq!(call_id.as_deref(), Some("c4"));
    assert_eq!(*agent, START);
    assert_eq!(preview.as_deref(), Some("task-4"));
    session.op(Op::Approval {
        request_id: *request_id,
        decision: no(),
    });
    assert_eq!(questions(&session.turn().await), 0);
    assert!(session.fake.sent("task-4").is_empty());
    session.cleaned_up(&["conv-2", "conv-3", "conv-4"]).await;
}

#[tokio::test]
async fn a_waiting_start_asks_in_ask_mode() {
    let op = Op::SetMode {
        mode: PermissionMode::Ask,
    };
    check_waiting_start(&Options::default(), op).await;
}

#[tokio::test]
async fn agents_ask_applies_to_a_waiting_start() {
    let options = Options {
        consent: Some(AgentConsent::WithoutSandbox),
        ..asking()
    };
    check_waiting_start(&options, Op::AgentsAsk).await;
}

async fn change_while_deciding(
    first: (String, String, String),
    mut options: Options,
    change: Op,
) -> Session {
    options.rules = held();
    let last = call("hold", "read_file", &json!({"path": "src/a.rs"}));
    let replies = vec![calls(vec![first, last]), say("Готово.")];
    let mut session = Session::start(one_runner(replies), &options);
    let events = session
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    let Some(Event::ApprovalRequested {
        request_id,
        summary,
        ..
    }) = events.last()
    else {
        unreachable!()
    };
    assert!(summary.ends_with("a.rs"), "{summary}");
    session.op(change);
    session.op(Op::Approval {
        request_id: *request_id,
        decision: no(),
    });
    session
}

#[tokio::test]
async fn agents_ask_applies_to_a_waiting_command_and_read() {
    let read = call("r1", "read_file", &json!({"path": "../outside.txt"}));
    for first in [command("x1", "echo one"), read] {
        let options = Options {
            consent: Some(AgentConsent::WithoutSandbox),
            ..asking()
        };
        let mut session = change_while_deciding(first, options, Op::AgentsAsk).await;
        let asked = session.asked(no()).await;
        assert_eq!(asked.agent, CALL);
        if asked.risk == Some(Risk::Execute) {
            assert!(asked.reason.contains("run_command"), "{}", asked.reason);
        }
        assert_eq!(questions(&session.turn().await), 0);
        assert_eq!(statuses(&session, 0), [ToolStatus::Rejected; 2]);
    }
}

#[tokio::test]
async fn plan_applies_to_a_waiting_read_with_consent() {
    let options = Options {
        consent: Some(AgentConsent::WithoutSandbox),
        ..asking()
    };
    let read = call("r1", "read_file", &json!({"path": "../outside.txt"}));
    let change = Op::SetMode {
        mode: PermissionMode::Plan,
    };
    let mut session = change_while_deciding(read, options, change).await;
    assert_eq!(questions(&session.turn().await), 0);
    assert_eq!(statuses(&session, 0), [ToolStatus::Rejected; 2]);
}

#[tokio::test]
async fn plan_checks_an_approved_read_and_keeps_the_answer_to_the_same_rule() {
    let options = Options {
        rules: held(),
        ..Options::default()
    };
    let outside = call("r1", "read_file", &json!({"path": "../outside.txt"}));
    let inside = call("r2", "read_file", &json!({"path": "src/a.rs"}));
    let replies = vec![calls(vec![outside, inside]), say("Готово.")];
    let mut session = Session::start(one_runner(replies), &options);
    let first = session.asked(Decision::Allow).await;
    assert!(first.summary.ends_with("outside.txt"), "{}", first.summary);
    let events = session
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    let Some(Event::ApprovalRequested {
        request_id,
        summary,
        ..
    }) = events.last()
    else {
        unreachable!()
    };
    assert!(summary.ends_with("a.rs"), "{summary}");
    session.op(Op::SetMode {
        mode: PermissionMode::Plan,
    });
    session.op(Op::Approval {
        request_id: *request_id,
        decision: Decision::Allow,
    });
    assert_eq!(questions(&session.turn().await), 0);
    assert_eq!(
        statuses(&session, 0),
        [ToolStatus::Rejected, ToolStatus::Ok]
    );
}

#[tokio::test]
async fn ask_mode_applies_to_a_waiting_read_and_server_call() {
    let read = call("r1", "read_file", &json!({"path": "../outside.txt"}));
    let server = call("s1", "mcp__web__fetch", &json!({}));
    for (first, kind) in [
        (read, ApprovalKind::Tool),
        (server, ApprovalKind::ServerTool),
    ] {
        let options = Options {
            confirmations: Confirmations::SkipAll,
            ..Options::default()
        };
        let change = Op::SetMode {
            mode: PermissionMode::Ask,
        };
        let mut session = change_while_deciding(first, options, change).await;
        assert_eq!(session.asked(no()).await.kind, kind);
        assert_eq!(questions(&session.turn().await), 0);
        assert_eq!(statuses(&session, 0), [ToolStatus::Rejected; 2]);
    }
}

/// The statuses of the results message `n` of the only agent.
fn statuses(session: &Session, n: usize) -> Vec<ToolStatus> {
    let results = session.fake.results("task-1", n);
    results.iter().map(|result| result.status).collect()
}

/// The texts sent to the agent with this task after the first one.
fn texts(session: &Session, task: &str) -> Vec<String> {
    let sent = session.fake.sent(task).into_iter().skip(1);
    sent.filter_map(|message| match message.content {
        OutgoingContent::Text(text) => Some(text),
        OutgoingContent::ToolResults(_) => None,
    })
    .collect()
}

#[tokio::test]
async fn ten_commands_need_one_question() {
    let mut replies: Vec<Reply> = (1..=10).map(echo).collect();
    replies.push(say("Готово."));
    let mut session = Session::start(one_runner(replies), &asking());
    let start = session.asked(Decision::AllowAlways).await;
    assert_eq!(start.summary, "run: T-task-1");
    assert_eq!(start.agent, START);
    assert_eq!(questions(&session.turn().await), 0);
    for n in 0..10 {
        assert_eq!(statuses(&session, n), [ToolStatus::Ok]);
    }
    assert!(text_of(&result(&session)).contains("Status: done\n"));
}

/// The answer may also be given to a question of the running agent. What it does not cover is
/// asked about, and `deny` refuses.
#[tokio::test]
async fn the_consent_leaves_out_what_is_dangerous() {
    let unsandboxed = json!({"command": "echo net", "unsandboxed": true, "reason": "network"});
    let replies = vec![
        echo(1),
        echo(2),
        calls(vec![command("d1", "rm -rf made")]),
        calls(vec![call("u1", "run_command", &unsandboxed)]),
        calls(vec![command("k1", "echo secret")]),
        calls(vec![command("n1", "echo never")]),
        calls(vec![call("s1", "mcp__web__fetch", &json!({}))]),
        echo(3),
        say("Готово."),
    ];
    let options = Options {
        rules: PermissionRules {
            ask: vec!["run_command(echo secret)".into()],
            deny: vec!["run_command(echo never)".into()],
            ..PermissionRules::default()
        },
        ..asking()
    };
    let mut session = Session::start(one_runner(replies), &options);
    session.asked(Decision::Allow).await;
    let first = session.asked(Decision::AllowAlways).await;
    assert_eq!(
        (first.summary.as_str(), first.agent),
        ("echo 1", CALL),
        "the start allowed nothing more"
    );
    for (kind, part) in [
        (ApprovalKind::Tool, "rm -rf made"),
        (ApprovalKind::Unsandboxed, "echo net"),
        (ApprovalKind::Tool, "echo secret"),
        (ApprovalKind::ServerTool, ""),
    ] {
        let asked = session.asked(no()).await;
        assert_eq!((asked.kind, asked.agent), (kind, OTHER));
        assert!(asked.summary.contains(part), "{}", asked.summary);
    }
    assert_eq!(questions(&session.turn().await), 0);
    for n in [0, 1, 7] {
        assert_eq!(statuses(&session, n), [ToolStatus::Ok], "{n}");
    }
    for n in 2..7 {
        assert_eq!(statuses(&session, n), [ToolStatus::Rejected], "{n}");
    }
}

#[tokio::test]
async fn declining_the_server_tool_limit_stops_the_agent_at_the_limit() {
    let validate = |id| calls(vec![call(id, "mcp__syntax-checker__validate", &json!({}))]);
    let fake = one_runner(vec![validate("s1"), validate("s2")]);
    let mut session = Session::start_configured(project(), fake, &Options::default(), |config| {
        config.server_tools.max_auto_accept_in_row = 1;
    });
    assert_eq!(
        session.asked(no()).await.kind,
        ApprovalKind::ServerToolLimit
    );
    assert_eq!(statuses(&session, 0), [ToolStatus::Accepted]);
    session.turn().await;
    let result = result(&session);
    assert_eq!(result.status, ToolStatus::Error);
    assert!(text_of(&result).contains("Status: limit: "), "{result:?}");
    session.cleaned_up(&["conv-2"]).await;
}

#[tokio::test]
async fn finish_after_declining_the_budget_keeps_the_limit_before_the_first_message() {
    let mut fake = one_agent(vec![]);
    fake.used_percent = 99.9;
    let mut session = Session::start(fake, &Options::default());
    assert_eq!(session.asked(no()).await.kind, ApprovalKind::ContinueTurn);
    session.op(Op::FinishAgents);
    let events = session.turn().await;
    assert!(session.fake.sent("task-1").is_empty());
    assert_eq!(session.fake.server().created, 1);
    let result = result(&session);
    assert!(text_of(&result).contains("Status: limit: "), "{result:?}");
    assert_eq!(result.status, ToolStatus::Error);
    let progress = progress_of(&events, "c1");
    assert!(progress.last().unwrap().starts_with(text::LIMIT));
    session.cleaned_up(&[]).await;
}

#[tokio::test]
async fn finish_after_declining_the_round_limit_sends_no_concluding_request() {
    let options = Options {
        max_rounds: Some(1),
        ..Options::default()
    };
    let fake = one_agent(vec![read("r1", "src/a.rs"), read("r2", "src/a.rs")]);
    let mut session = Session::start(fake, &options);
    assert_eq!(session.asked(no()).await.kind, ApprovalKind::ContinueTurn);
    session.op(Op::FinishAgents);
    session.turn().await;
    assert_eq!(session.fake.sent("task-1").len(), 2);
    let result = result(&session);
    assert!(text_of(&result).contains("Status: limit: "), "{result:?}");
    assert_eq!(result.status, ToolStatus::Error);
    session.cleaned_up(&["conv-2"]).await;
}

#[tokio::test]
async fn finish_after_declining_a_limit_sends_no_concluding_request() {
    for wait_for_budget in [false, true] {
        finish_after_refusal(wait_for_budget).await;
    }
}

async fn finish_after_refusal(wait_for_budget: bool) {
    let validate = |id| calls(vec![call(id, "mcp__syntax-checker__validate", &json!({}))]);
    let mut fake = one_runner(vec![validate("s1"), validate("s2"), say("Лишний ответ.")]);
    let started = Arc::new(tokio::sync::Notify::new());
    fake.stall_budget_after = Some((3, Arc::clone(&started)));
    let mut session = Session::start_configured(project(), fake, &Options::default(), |config| {
        config.server_tools.max_auto_accept_in_row = 1;
    });
    assert_eq!(
        session.asked(no()).await.kind,
        ApprovalKind::ServerToolLimit
    );
    if wait_for_budget {
        tokio::time::timeout(WAIT, started.notified())
            .await
            .unwrap();
    }
    session.op(Op::FinishAgents);
    session.turn().await;
    assert_eq!(session.fake.sent("task-1").len(), 2);
    let result = result(&session);
    assert_eq!(result.status, ToolStatus::Error);
    assert!(text_of(&result).contains("Status: limit: "), "{result:?}");
    session.cleaned_up(&["conv-2"]).await;
}

#[tokio::test]
async fn a_server_tool_approval_lasts_only_for_the_agent_that_asked() {
    const TOOL: &str = "mcp__web__fetch";
    let fetch = |id| calls(vec![call(id, TOOL, &json!({"url": "https://example.org"}))]);
    for limit in [1, 0] {
        let parent = vec![
            calls(vec![runner("c1", "task-1")]),
            calls(vec![runner("c2", "task-2")]),
            say("Итог."),
        ];
        let fake = Fake::new(vec![
            (PARENT, parent),
            ("task-1", vec![fetch("s1"), fetch("s2"), say("Раз.")]),
            ("task-2", vec![fetch("s3"), say("Два.")]),
        ]);
        let saved = Arc::new(Mutex::new(Vec::new()));
        let mut session = Session::start_configured(project(), fake, &asking(), |config| {
            config.server_tools.max_auto_accept_in_row = limit;
            let saved = Arc::clone(&saved);
            config.persist_rule = Some(Arc::new(move |rule| {
                saved.lock().unwrap().push(rule.to_owned());
                Ok(String::new())
            }));
        });
        assert_eq!(session.asked(Decision::Allow).await.agent, START);
        let answer = if limit > 0 {
            Decision::AllowAlways
        } else {
            Decision::Allow
        };
        let first = session.asked(answer).await;
        assert_eq!((first.kind, first.agent), (ApprovalKind::ServerTool, OTHER));
        assert_eq!(first.always.as_deref(), (limit > 0).then_some(TOOL));
        if limit == 0 {
            let second = session.asked(Decision::Allow).await;
            assert_eq!(second.kind, ApprovalKind::ServerTool);
            assert_eq!(second.always, None);
        }
        assert_eq!(session.asked(Decision::Allow).await.agent, START);
        let next = session.asked(no()).await;
        assert_eq!((next.kind, next.agent), (ApprovalKind::ServerTool, OTHER));
        assert_eq!(next.always, first.always);
        assert_eq!(questions(&session.turn().await), 0);
        assert_eq!(statuses(&session, 0), [ToolStatus::Accepted]);
        assert_eq!(statuses(&session, 1), [ToolStatus::Accepted]);
        assert_eq!(
            session.fake.results("task-2", 0)[0].status,
            ToolStatus::Rejected
        );
        assert!(saved.lock().unwrap().is_empty());
    }
}

/// Three agents: "always" at the first start, or at the first command while the others may wait
/// with theirs. Only what is dangerous is asked about after it.
#[tokio::test]
async fn one_always_is_enough_for_all_agents() {
    for at_start in [true, false] {
        let agent = || vec![echo(1), echo(2), say("Готово.")];
        let risky = vec![
            echo(1),
            calls(vec![command("d1", "rm -rf made")]),
            say("Всё."),
        ];
        let starts = [1, 2, 3].map(|n| runner(&format!("c{n}"), &format!("task-{n}")));
        let fake = Fake::new(vec![
            (PARENT, vec![calls(starts.into()), say("Итог.")]),
            ("task-1", agent()),
            ("task-2", agent()),
            ("task-3", risky),
        ]);
        let mut session = Session::start(fake, &asking());
        if at_start {
            assert_eq!(session.asked(Decision::AllowAlways).await.agent, START);
        } else {
            for _ in 1..=3 {
                assert_eq!(session.asked(Decision::Allow).await.agent, START);
            }
            assert_eq!(session.asked(Decision::AllowAlways).await.agent, CALL);
        }
        let danger = session.asked(no()).await;
        assert_eq!(
            (danger.summary.as_str(), danger.agent),
            ("rm -rf made", OTHER)
        );
        assert_eq!(questions(&session.turn().await), 0);
    }
}

/// `plan` refuses in spite of the consent; it holds again in the other modes.
#[tokio::test]
async fn plan_is_stronger_than_the_consent() {
    use PermissionMode::{Ask, AutoEdit, Plan};
    for (modes, status) in [
        (vec![Ask], ToolStatus::Ok),
        (vec![Plan], ToolStatus::Rejected),
        (vec![Plan, AutoEdit], ToolStatus::Ok),
    ] {
        let replies = vec![echo(1), hold(), echo(2), say("Всё.")];
        let options = Options {
            mode: AutoEdit,
            rules: held(),
            ..Options::default()
        };
        let mut session = Session::start(one_runner(replies), &options);
        session.asked(Decision::AllowAlways).await;
        // This question holds the agent while the mode changes.
        let events = session
            .until(|e| matches!(e, Event::ApprovalRequested { .. }))
            .await;
        let Some(Event::ApprovalRequested {
            request_id,
            summary,
            ..
        }) = events.last()
        else {
            unreachable!()
        };
        assert!(summary.ends_with("a.rs"), "{summary}");
        for mode in &modes {
            session.op(Op::SetMode { mode: *mode });
        }
        session.op(Op::Approval {
            request_id: *request_id,
            decision: Decision::Allow,
        });
        assert_eq!(questions(&session.turn().await), 0, "{modes:?}");
        assert_eq!(statuses(&session, 1), [ToolStatus::Ok], "{modes:?}");
        assert_eq!(statuses(&session, 2), [status], "{modes:?}");
    }
}

/// The consent of an earlier session: no questions at all, but only as far as it goes. Rules and
/// `plan` are stronger, and an old rule for one agent gives no consent.
#[tokio::test]
async fn a_saved_consent_holds_from_the_start() {
    let agent = || one_runner(vec![echo(1), say("Готово.")]);
    let with = |consent| Options {
        consent: Some(consent),
        ..asking()
    };
    let mut session = Session::start(agent(), &with(AgentConsent::WithoutSandbox));
    assert_eq!(questions(&session.turn().await), 0);
    assert_eq!(statuses(&session, 0), [ToolStatus::Ok]);

    // Given for work in the sandbox; there is none now.
    let mut session = Session::start(agent(), &with(AgentConsent::InSandbox));
    assert_eq!(session.asked(Decision::Allow).await.agent, START);
    assert_eq!(session.asked(Decision::Allow).await.agent, CALL);
    assert_eq!(questions(&session.turn().await), 0);

    let mut options = with(AgentConsent::WithoutSandbox);
    options.rules.ask = vec!["run_agent".into()];
    let mut session = Session::start(agent(), &options);
    assert_eq!(session.asked(Decision::Allow).await.agent, None);
    assert_eq!(questions(&session.turn().await), 0);

    let mut options = asking();
    options.rules.allow = vec!["run_agent(run: T-task-1)".into()];
    let mut session = Session::start(agent(), &options);
    assert_eq!(session.asked(Decision::Allow).await.agent, CALL);
    assert_eq!(questions(&session.turn().await), 0);

    let mut denied = with(AgentConsent::WithoutSandbox);
    denied.rules.deny = vec!["run_agent".into()];
    let mut plan = with(AgentConsent::WithoutSandbox);
    plan.mode = PermissionMode::Plan;
    for options in [denied, plan] {
        let mut session = Session::start(agent(), &options);
        assert_eq!(questions(&session.turn().await), 0);
        assert_eq!(result(&session).status, ToolStatus::Rejected);
    }
}

/// `/agents ask` while an agent runs: its next ordinary command is asked about, and an earlier
/// "yes" to the same command does not count any more.
#[tokio::test]
async fn a_running_agent_asks_again_when_the_consent_is_withdrawn() {
    for answer in [Decision::AllowAlways, Decision::Allow] {
        let always = answer == Decision::AllowAlways;
        let replies = vec![echo(1), hold(), echo(1), say("Всё.")];
        let options = Options {
            rules: held(),
            ..asking()
        };
        let mut session = Session::start(one_runner(replies), &options);
        session.asked(answer).await;
        if !always {
            assert_eq!(session.asked(Decision::Allow).await.agent, CALL);
        }
        // This question holds the agent meanwhile.
        let events = session
            .until(|e| matches!(e, Event::ApprovalRequested { .. }))
            .await;
        let Some(Event::ApprovalRequested {
            request_id,
            summary,
            ..
        }) = events.last()
        else {
            unreachable!()
        };
        assert!(summary.ends_with("a.rs"), "{summary}");
        session.op(Op::AgentsAsk);
        session.op(Op::Approval {
            request_id: *request_id,
            decision: Decision::Allow,
        });
        let again = session.asked(Decision::Allow).await;
        assert_eq!((again.summary.as_str(), again.agent), ("echo 1", CALL));
        assert_eq!(questions(&session.turn().await), 0);
        assert_eq!(statuses(&session, 2), [ToolStatus::Ok]);
    }
}

/// How many of the commands two agents of `role` run are asked about, each answered "yes".
async fn asked_of_two(tmp: tempfile::TempDir, role: Start, commands: [&str; 2]) -> usize {
    let agent = |line: &str| vec![calls(vec![command("x1", line)]), say("Готово.")];
    let starts = vec![role("c1", "task-1"), role("c2", "task-2")];
    let fake = Fake::new(vec![
        (PARENT, vec![calls(starts), say("Итог.")]),
        ("task-1", agent(commands[0])),
        ("task-2", agent(commands[1])),
    ]);
    let mut session = Session::start_in(tmp, fake, &asking());
    for _ in 1..=2 {
        assert_eq!(session.asked(Decision::Allow).await.agent, START);
    }
    session.asked(Decision::Allow).await;
    let mut asked = 1;
    loop {
        // A code agent's copies are real Git, so this wait covers it.
        let events = session
            .until_git(|e| {
                matches!(
                    e,
                    Event::ApprovalRequested { .. } | Event::TurnCompleted { .. }
                )
            })
            .await;
        let Some(Event::ApprovalRequested { request_id, .. }) = events.last() else {
            return asked;
        };
        asked += 1;
        session.op(Op::Approval {
            request_id: *request_id,
            decision: Decision::Allow,
        });
    }
}

type Start = fn(&str, &str) -> (String, String, String);

#[tokio::test]
async fn an_agent_question_names_its_own_directory_for_a_command() {
    let replies = vec![echo(1), say("Готово.")];
    let mut session = Session::start_configured(project(), one_runner(replies), &asking(), |cfg| {
        cfg.cwd = cfg.cwd.canonicalize().unwrap();
    });
    assert_eq!(session.asked(Decision::Allow).await.agent, START);
    let asked = session.asked(no()).await;
    assert_eq!(asked.agent, CALL);
    let path = session.root().canonicalize().unwrap();
    let shown = naparnik_core::permissions::shown_root(&path);
    assert!(asked.reason.contains(&shown), "{}", asked.reason);
    session.turn().await;
    session.cleaned_up(&["conv-2"]).await;
}

#[tokio::test]
async fn an_agent_question_names_the_command_directory() {
    let tmp = project();
    std::fs::create_dir(tmp.path().join("proj/other")).unwrap();
    let echo_in = |id, cwd: &str| {
        let args = json!({"command": "echo 1", "cwd": cwd});
        call(id, "run_command", &args)
    };
    let replies = vec![
        calls(vec![echo_in("x1", "src"), echo_in("x2", "other")]),
        calls(vec![echo_in("x3", "other"), echo_in("x4", "src/../other")]),
        say("Готово."),
    ];
    let mut session = Session::start_in(tmp, one_runner(replies), &asking());
    assert_eq!(session.asked(Decision::Allow).await.agent, START);
    for dir in ["src", "other"] {
        let asked = session.asked(Decision::Allow).await;
        assert_eq!(asked.agent, CALL);
        assert_eq!(asked.summary, "echo 1");
        let path = session.root().join(dir).canonicalize().unwrap();
        let shown = naparnik_core::permissions::shown_root(&path);
        assert!(asked.reason.contains(&shown), "{}", asked.reason);
    }
    assert_eq!(questions(&session.turn().await), 0);
    assert_eq!(statuses(&session, 0), [ToolStatus::Ok, ToolStatus::Ok]);
    assert_eq!(statuses(&session, 1), [ToolStatus::Ok, ToolStatus::Ok]);
}

#[tokio::test]
async fn the_report_keeps_the_exit_code_when_a_later_message_reuses_an_id() {
    let replies = vec![
        calls(vec![command("x1", "exit 3")]),
        read("x1", "src/a.rs"),
        say("Готово."),
    ];
    let mut session = Session::start(one_runner(replies), &Options::default());
    session.turn().await;
    assert_eq!(statuses(&session, 1), [ToolStatus::Ok]);
    let result = result(&session);
    let text = text_of(&result);
    assert!(text.contains("Command: exit 3 -> exit code: 3\n"), "{text}");
}

#[tokio::test]
async fn the_same_question_of_two_agents_is_asked_once() {
    let same = ["echo 1", "echo 1"];
    assert_eq!(asked_of_two(project(), runner, same).await, 1);
    assert_eq!(
        asked_of_two(project(), runner, ["echo 1", "echo 1 "]).await,
        2
    );
    let dangerous = ["rm -rf made", "rm -rf made"];
    assert_eq!(asked_of_two(project(), runner, dangerous).await, 2);
    let attachments = ["./bin/naparnik acp"; 2];
    assert_eq!(asked_of_two(project(), runner, attachments).await, 2);
    let paths = ["echo crates/naparnik-cli/attachments.rs"; 2];
    assert_eq!(asked_of_two(project(), runner, paths).await, 1);
    // Each works in a directory of its own.
    assert_eq!(asked_of_two(repository(), coder, same).await, 2);
}

/// Two starts with the same role, title and task are one question; in the next turn it is asked
/// again. A refusal answers only its own question.
#[tokio::test]
async fn the_same_start_is_asked_once_in_a_turn() {
    let two = || calls(vec![runner("c1", "task-1"), runner("c2", "task-1")]);
    let parent = vec![two(), say("Раз."), two(), say("Два."), two(), say("Три.")];
    let agents = (0..4).map(|_| say("Готово.")).collect();
    let fake = Fake::new(vec![(PARENT, parent), ("task-1", agents)]);
    let mut session = Session::start(fake, &asking());
    session.asked(Decision::Allow).await;
    assert_eq!(questions(&session.turn().await), 0);
    let again = |session: &Session| {
        session.op(Op::UserInput {
            text: "ещё".into()
        });
    };
    again(&session);
    session.asked(Decision::Allow).await;
    assert_eq!(questions(&session.turn().await), 0);
    again(&session);
    session.asked(no()).await;
    session.asked(no()).await;
    assert_eq!(questions(&session.turn().await), 0);
}

/// The edits of a code agent in its copy are covered, the settings there and the patch for the
/// project are not.
#[tokio::test]
async fn a_code_agent_edits_its_copy_without_questions() {
    let agent = vec![
        calls(vec![write("w1", "src/new.rs", "new\n")]),
        calls(vec![command("x1", "echo 1")]),
        calls(vec![write("w2", ".naparnik/config.toml", "x = 1\n")]),
        say("Сделал."),
    ];
    let apply = call("p1", "apply_agent_patch", &json!({"agent": "agent-1"}));
    let parent = vec![
        calls(vec![coder("c1", "task-1")]),
        calls(vec![apply]),
        say("Итог."),
    ];
    let fake = Fake::new(vec![(PARENT, parent), ("task-1", agent)]);
    let mut session = Session::start_in(repository(), fake, &asking());
    assert_eq!(session.asked(Decision::AllowAlways).await.agent, START);
    let settings = session.asked(no()).await;
    assert!(settings.summary.contains("config.toml"));
    assert_eq!(settings.agent, OTHER);
    let patch = session.asked(no()).await;
    assert_eq!(patch.summary, "agent-1: src/new.rs");
    assert_eq!(patch.agent, None);
    assert_eq!(questions(&session.turn().await), 0);
}

/// The open question is dropped, the last turn has no tools, and its answer comes back.
#[tokio::test]
async fn an_agent_asked_to_finish_returns_what_it_has() {
    let replies = vec![
        echo(1),
        echo(2),
        calls(vec![
            command("x3", "echo 3"),
            call("s1", "mcp__web__fetch", &json!({})),
        ]),
        say("Нашёл половину."),
    ];
    let mut session = Session::start(one_runner(replies), &asking());
    session.asked(Decision::Allow).await;
    session.asked(Decision::Allow).await;
    assert_eq!(session.asked(Decision::FinishAgent).await.agent, CALL);
    let events = tokio::time::timeout(Duration::from_secs(2), session.turn())
        .await
        .unwrap();
    assert_eq!(questions(&events), 0);
    let progress = progress_of(&events, "c1");
    assert!(
        progress.contains(&text::FINISHING.to_owned()),
        "{progress:?}"
    );
    assert_eq!(texts(&session, "task-1"), [model_text::FINISH]);
    // Message 1 has the first command, 2 is the request to finish, 3 the refusals.
    let refused = session.fake.results("task-1", 2);
    assert_eq!(refused.len(), 2);
    for refused in refused {
        assert_eq!(refused.status, ToolStatus::Rejected);
        assert!(text_of(&refused).contains("asked you to finish"));
    }
    let result = result(&session);
    let text = text_of(&result);
    assert_eq!(result.status, ToolStatus::Ok);
    assert!(text.contains("Status: finished early: "), "{text}");
    assert!(text.contains("Command: echo 1 -> exit code: 0\n"), "{text}");
    assert!(text.ends_with("Нашёл половину."), "{text}");
    session.cleaned_up(&["conv-2"]).await;
}

fn progress_message() -> Reply {
    let tool = call("r1", "read_file", &json!({"path": "src/a.rs"}));
    Reply::Say("Читаю файл.".into(), vec![tool])
}

async fn finish_after_blank(last: Reply) -> (ToolContent, Vec<Event>) {
    let mut fake = one_agent(vec![progress_message(), say(" \n"), last]);
    let started = Arc::new(tokio::sync::Notify::new());
    fake.stall_budget_after = Some((3, Arc::clone(&started)));
    let mut session = Session::start(fake, &Options::default());
    tokio::time::timeout(WAIT, started.notified())
        .await
        .unwrap();
    session.op(Op::FinishAgents);
    let events = session.turn().await;
    assert_eq!(texts(&session, "task-1"), [model_text::FINISH]);
    let result = result(&session);
    assert_eq!(result.status, ToolStatus::Ok);
    assert!(text_of(&result).contains("Status: finished early: "));
    session.cleaned_up(&["conv-2"]).await;
    (result, events)
}

#[tokio::test]
async fn finish_requests_a_conclusion_after_a_blank_answer() {
    let (result, _) = finish_after_blank(say("Проверил.")).await;
    let text = text_of(&result);
    assert!(text.ends_with("Проверил."), "{text}");
    assert!(!text.contains("Читаю файл."), "{text}");
}

fn check_previous_message(result: &ToolContent, events: &[Event]) {
    let text = text_of(result);
    assert_eq!(result.status, ToolStatus::Ok);
    assert!(text.contains("without a final answer"), "{text}");
    assert!(text.contains("last nonempty message"), "{text}");
    assert!(text.ends_with("Читаю файл."), "{text}");
    assert!(events.iter().any(|e| matches!(e, Event::ToolCallFinished {
        call_id, output_preview, ..
    } if call_id == "c1" && output_preview.contains("без итогового ответа")
        && output_preview.contains("последнее непустое сообщение")
        && output_preview.ends_with("Читаю файл."))));
}

#[tokio::test]
async fn a_blank_final_message_does_not_report_progress_as_the_answer() {
    let fake = one_agent(vec![progress_message(), say("")]);
    let mut session = Session::start(fake, &Options::default());
    let events = session.turn().await;
    let result = result(&session);
    check_previous_message(&result, &events);
    assert!(!text_of(&result).contains("finished early"));
}

#[tokio::test]
async fn a_blank_answer_with_no_earlier_text_promises_no_message() {
    let mut session = Session::start(one_agent(vec![say(" ")]), &Options::default());
    let events = session.turn().await;
    let result = result(&session);
    let text = text_of(&result);
    assert_eq!(result.status, ToolStatus::Ok);
    assert!(text.contains("without a final answer"), "{text}");
    assert!(!text.contains("last nonempty message"), "{text}");
    assert!(text.ends_with(model_text::NO_ANSWER), "{text}");
    let progress = progress_of(&events, "c1");
    assert_eq!(
        progress.last().unwrap(),
        "закончил работу без итогового ответа"
    );
}

#[tokio::test]
async fn a_blank_conclusion_identifies_the_previous_message() {
    let (result, events) = finish_after_blank(say("  ")).await;
    check_previous_message(&result, &events);
}

#[tokio::test]
async fn a_blank_conclusion_is_final_even_if_the_stream_stays_open() {
    let last = Reply::HangAfter(vec![answer("last", " ".into(), Vec::new())]);
    let (result, events) = finish_after_blank(last).await;
    check_previous_message(&result, &events);
    assert!(!text_of(&result).contains("90 seconds"));
}

#[tokio::test]
async fn a_blank_message_before_finish_does_not_erase_the_timeout_fallback() {
    let (result, events) = finish_after_blank(Reply::Hang).await;
    let text = text_of(&result);
    assert!(text.contains("last message received"), "{text}");
    assert!(text.ends_with("Читаю файл."), "{text}");
    check_timeout_on_screen(&events, "последнее полученное сообщение", "Читаю файл.");
}

async fn finish_with_open_stream(earlier: &str, last: Reply) -> (ToolContent, Vec<Event>) {
    let first = Reply::Say(earlier.into(), vec![command("x1", "echo 1")]);
    let mut session = Session::start(one_runner(vec![first, last]), &asking());
    assert_eq!(session.asked(Decision::Allow).await.agent, START);
    session
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    session.op(Op::FinishAgents);
    let events = session.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert_eq!(texts(&session, "task-1"), [model_text::FINISH]);
    let result = result(&session);
    let text = text_of(&result);
    assert_eq!(result.status, ToolStatus::Ok);
    assert!(text.contains("Status: finished early: "), "{text}");
    session.cleaned_up(&["conv-2"]).await;
    (result, events)
}

fn check_timeout_on_screen(events: &[Event], detail: &str, answer: &str) {
    let progress = progress_of(events, "c1");
    let line = progress.last().unwrap();
    assert!(line.contains("90 секунд"), "{line}");
    assert!(line.contains(detail), "{line}");
    assert!(events.iter().any(|e| matches!(e, Event::ToolCallFinished {
        call_id, output_preview, ..
    } if call_id == "c1" && output_preview.starts_with(line.as_str()) && output_preview.ends_with(answer))));
}

#[tokio::test]
async fn finish_returns_the_last_message_when_the_concluding_answer_times_out() {
    let (result, events) = finish_with_open_stream("Нашёл половину.", Reply::Hang).await;
    let text = text_of(&result);
    assert!(
        text.contains("concluding answer did not arrive within 90 seconds"),
        "{text}"
    );
    assert!(text.contains("last message received"), "{text}");
    assert!(text.ends_with("Нашёл половину."), "{text}");
    check_timeout_on_screen(&events, "последнее полученное сообщение", "Нашёл половину.");
}

fn delta(text: &str) -> StreamEvent {
    StreamEvent::TextDelta {
        uuid: "last".into(),
        text: text.into(),
    }
}

#[tokio::test]
async fn finish_marks_the_streamed_part_of_the_concluding_answer_as_cut() {
    let last = Reply::HangAfter(vec![delta("Нашёл "), delta("две строки и")]);
    let (result, events) = finish_with_open_stream("Смотрю файл.", last).await;
    let text = text_of(&result);
    assert!(
        text.contains("concluding answer did not arrive within 90 seconds"),
        "{text}"
    );
    assert!(text.contains("last message received was cut off"), "{text}");
    assert!(text.ends_with("Нашёл две строки и"), "{text}");
    assert!(!text.contains("Смотрю файл."), "{text}");
    check_timeout_on_screen(
        &events,
        "последнее полученное сообщение (ответ оборван)",
        "Нашёл две строки и",
    );
}

#[tokio::test]
async fn finish_keeps_a_complete_message_while_the_stream_is_still_open() {
    let last = Reply::HangAfter(vec![
        delta("Начало"),
        answer("last", "Нашёл две строки.".into(), Vec::new()),
    ]);
    let (result, events) = finish_with_open_stream("Смотрю файл.", last).await;
    let text = text_of(&result);
    assert!(text.ends_with("Нашёл две строки."), "{text}");
    assert!(!text.contains("90 seconds"), "{text}");
    let progress = progress_of(&events, "c1");
    assert!(progress.last().unwrap().starts_with(text::EARLY));
}

#[tokio::test]
async fn finish_reports_an_empty_history_when_no_text_arrived() {
    let (result, events) = finish_with_open_stream("", Reply::Hang).await;
    let text = text_of(&result);
    assert!(
        text.contains("concluding answer did not arrive within 90 seconds"),
        "{text}"
    );
    assert!(text.ends_with(model_text::NO_ANSWER), "{text}");
    check_timeout_on_screen(&events, "нет сообщений с текстом", "\n");
}

/// A model that goes on calling tools in its last turn is stopped; what it said before stays.
#[tokio::test]
async fn the_last_turn_ends_even_if_the_model_only_calls_tools() {
    let call = call("r1", "read_file", &json!({"path": "src/a.rs"}));
    let mut replies = vec![Reply::Say("Пока так.".into(), vec![call])];
    replies.extend((1..=4).map(echo));
    let mut session = Session::start(one_runner(replies), &asking());
    session.asked(Decision::Allow).await;
    session.asked(Decision::FinishAgent).await;
    assert_eq!(questions(&session.turn().await), 0);
    let result = result(&session);
    let text = text_of(&result);
    assert!(text.contains("Status: finished early: "), "{text}");
    assert!(text.ends_with("Пока так."), "{text}");
    session.cleaned_up(&["conv-2"]).await;
}

/// `/finish` reaches every agent: one that thinks, one that has not said a word, one that asks,
/// and one that still waits for its place.
#[tokio::test]
async fn finish_reaches_all_running_agents() {
    let starts = [1, 2, 3, 4].map(|n| runner(&format!("c{n}"), &format!("task-{n}")));
    let look = || read("r1", "src/a.rs");
    let fake = Fake::new(vec![
        (PARENT, vec![calls(starts.into()), say("Итог.")]),
        ("task-1", vec![look(), Reply::Hang, say("last-1")]),
        ("task-2", vec![Reply::Hang]),
        ("task-3", vec![look(), echo(1), say("last-3")]),
        ("task-4", vec![]),
    ]);
    let mut session = Session::start(fake, &asking());
    for _ in 1..=4 {
        session.asked(Decision::Allow).await;
    }
    session
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while session.fake.sent("task-1").len() < 2 || session.fake.sent("task-2").is_empty() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    session.op(Op::FinishAgents);
    let events = session.turn().await;
    assert_eq!(questions(&events), 0, "{events:?}");
    let results = session.fake.results(PARENT, 0);
    for (n, end) in [
        (0, "last-1"),
        (1, model_text::NO_ANSWER),
        (2, "last-3"),
        (3, model_text::NOT_STARTED),
    ] {
        let text = text_of(&results[n]);
        assert!(text.ends_with(end), "{n}: {text}");
        assert_eq!(text.contains("Status: finished early: "), n < 3, "{text}");
    }
    session.cleaned_up(&["conv-2", "conv-3", "conv-4"]).await;
}

#[tokio::test]
async fn an_interrupt_after_finish_stops_the_agent() {
    let replies = vec![read("r1", "src/a.rs"), echo(1), Reply::Hang];
    let mut session = Session::start(one_runner(replies), &asking());
    session.asked(Decision::Allow).await;
    session.asked(Decision::FinishAgent).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while texts(&session, "task-1").is_empty() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    session.op(Op::Interrupt);
    let events = session.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    session.cleaned_up(&["conv-2"]).await;
}

/// Every role is told to keep it short; "always" means the same for a research agent.
#[tokio::test]
async fn the_agents_know_the_measure() {
    let mut session = Session::start(one_agent(vec![say("Да.")]), &asking());
    assert_eq!(session.asked(Decision::Allow).await.agent, START);
    session.turn().await;
    let first = &session.fake.sent("task-1")[0];
    let OutgoingContent::Text(sent) = &first.content else {
        panic!("{first:?}")
    };
    assert!(sent.contains(model_text::MEASURE), "{sent}");
}
