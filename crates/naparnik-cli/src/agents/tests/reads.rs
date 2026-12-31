//! Reading files outside the project by agents: with the consent to agents without questions and
//! without it.

#![cfg(test)]

use naparnik_core::config::SandboxMode;
use naparnik_core::sandbox::{
    Availability, ProbeRunner, SandboxBackend, SandboxError, SandboxPolicy,
};
use naparnik_tools::command::SystemProbeRunner;

use super::code::{calls, coder, repository, write};
use super::questions::{held, hold};
use super::run::{one_runner, runner};
use super::*;

const OUTSIDE: &str = "../outside.txt";
const CALL: Option<AgentQuestion> = Some(AgentQuestion::Call { sandboxed: false });
const OTHER: Option<AgentQuestion> = Some(AgentQuestion::Other);

fn consented() -> Options {
    Options {
        consent: Some(AgentConsent::WithoutSandbox),
        ..asking()
    }
}

fn status(session: &Session, task: &str, n: usize) -> ToolStatus {
    session.fake.results(task, n)[0].status
}

/// Two agents, one that runs commands and one that only reads, with these replies.
fn two_agents(replies: impl Fn() -> Vec<Reply>) -> Fake {
    let starts = vec![runner("c1", "task-1"), agent("c2", "task-2")];
    Fake::new(vec![
        (PARENT, vec![calls(starts), say("Итог.")]),
        ("task-1", replies()),
        ("task-2", replies()),
    ])
}

/// `a` to the start of an agent: every reading tool, relative and absolute paths, also a file that
/// does not exist.
#[tokio::test]
async fn with_the_consent_agents_read_outside_without_questions() {
    let tmp = project();
    let absolute = tmp.path().join("outside.txt").display().to_string();
    let missing = tmp.path().join("AGENTS.md").display().to_string();
    let grep = json!({"pattern": "x", "path": OUTSIDE});
    let fake = two_agents(|| {
        vec![
            read("r1", OUTSIDE),
            read("r2", &absolute),
            read("r3", &missing),
            calls(vec![call("l1", "list_dir", &json!({"path": ".."}))]),
            calls(vec![call("g1", "grep", &grep)]),
            say("Готово."),
        ]
    });
    let mut session = Session::start_in(tmp, fake, &asking());
    session.asked(Decision::AllowAlways).await;
    assert_eq!(questions(&session.turn().await), 0);
    for task in ["task-1", "task-2"] {
        for n in [0, 1, 3, 4] {
            assert_eq!(status(&session, task, n), ToolStatus::Ok, "{task} {n}");
        }
        assert_eq!(status(&session, task, 2), ToolStatus::Error);
    }
}

/// `a` to the question about the file itself gives the same consent, and answers the same
/// question of another agent that waits.
#[tokio::test]
async fn always_to_a_read_outside_is_the_consent() {
    let missing = "../missing.md";
    let fake = two_agents(|| vec![read("r1", OUTSIDE), read("r2", missing), say("Готово.")]);
    let mut session = Session::start(fake, &asking());
    session.asked(Decision::Allow).await;
    session.asked(Decision::Allow).await;
    let asked = session.asked(Decision::AllowAlways).await;
    assert!(asked.summary.ends_with("outside.txt"), "{}", asked.summary);
    assert_eq!(asked.agent, CALL);
    assert_eq!(questions(&session.turn().await), 0);
}

/// Secrets and `deny` rules refuse, an `ask` rule asks: also one whose text reads like the reason
/// of a path outside.
#[tokio::test]
async fn rules_and_secrets_are_stronger_than_the_consent() {
    let lookalike = "../вне каталога проекта: x.txt";
    let replies = vec![
        read("r1", "../.env"),
        read("r2", "../denied.txt"),
        read("r3", OUTSIDE),
        read("r4", lookalike),
        say("Готово."),
    ];
    let options = Options {
        rules: PermissionRules {
            ask: vec![
                "read_file(*outside.txt)".into(),
                "read_file(*вне каталога проекта: *)".into(),
            ],
            deny: vec!["read_file(*denied.txt)".into()],
            ..PermissionRules::default()
        },
        ..consented()
    };
    let mut session = Session::start(one_runner(replies), &options);
    for part in ["outside.txt", "x.txt"] {
        let asked = session.asked(no()).await;
        assert!(asked.summary.ends_with(part), "{}", asked.summary);
        assert_eq!(asked.agent, OTHER);
    }
    assert_eq!(questions(&session.turn().await), 0);
    for n in 0..4 {
        assert_eq!(status(&session, "task-1", n), ToolStatus::Rejected, "{n}");
    }
}

#[tokio::test]
async fn plan_refuses_a_read_outside_in_spite_of_the_consent() {
    let options = Options {
        rules: held(),
        ..consented()
    };
    let replies = vec![hold(), read("r1", OUTSIDE), say("Готово.")];
    let mut session = Session::start(one_agent(replies), &options);
    // No agent starts in `plan`: the mode changes while this one waits for the answer.
    let events = session
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    let Some(Event::ApprovalRequested { request_id, .. }) = events.last() else {
        unreachable!()
    };
    session.op(Op::SetMode {
        mode: PermissionMode::Plan,
    });
    session.op(Op::Approval {
        request_id: *request_id,
        decision: Decision::Allow,
    });
    assert_eq!(questions(&session.turn().await), 0);
    assert_eq!(status(&session, "task-1", 1), ToolStatus::Rejected);
}

#[tokio::test]
async fn a_write_outside_is_asked_about_in_spite_of_the_consent() {
    let tmp = repository();
    let path = tmp.path().join("made.txt");
    let agent = vec![
        calls(vec![write("w1", &path.display().to_string(), "x\n")]),
        say("Готово."),
    ];
    let parent = vec![calls(vec![coder("c1", "task-1")]), say("Итог.")];
    let fake = Fake::new(vec![(PARENT, parent), ("task-1", agent)]);
    let mut session = Session::start_in(tmp, fake, &consented());
    let asked = session.asked(no()).await;
    assert_eq!((asked.risk, asked.agent), (Some(Risk::Edit), OTHER));
    assert_eq!(questions(&session.turn_git().await), 0);
    assert!(!path.exists());
}

/// `a` there saves the rule for that file, for the next agents too.
#[tokio::test]
async fn always_to_a_write_outside_holds_for_every_agent() {
    let tmp = repository();
    let path = tmp.path().join("made.txt").display().to_string();
    let agent = || vec![calls(vec![write("w1", &path, "x\n")]), say("Готово.")];
    let parent = vec![
        calls(vec![coder("c1", "task-1")]),
        calls(vec![coder("c2", "task-2")]),
        say("Итог."),
    ];
    let fake = Fake::new(vec![
        (PARENT, parent),
        ("task-1", agent()),
        ("task-2", agent()),
    ]);
    let mut session = Session::start_in(tmp, fake, &consented());
    let asked = session.asked(Decision::AllowAlways).await;
    assert_eq!(asked.agent, OTHER);
    assert_eq!(questions(&session.turn_git().await), 0);
    assert_eq!(status(&session, "task-1", 0), ToolStatus::Ok);
}

#[tokio::test]
async fn the_main_chat_asks_about_a_read_outside_in_spite_of_the_consent() {
    let parent = vec![read("r1", OUTSIDE), say("Готово.")];
    let mut session = Session::start(Fake::new(vec![(PARENT, parent)]), &consented());
    let asked = session.asked(no()).await;
    assert!(asked.summary.ends_with("outside.txt"), "{}", asked.summary);
    assert_eq!(asked.agent, None);
    assert_eq!(questions(&session.turn().await), 0);
}

/// `a` of the main chat is for that one file, in the same session too.
#[tokio::test]
async fn always_in_the_main_chat_holds_for_the_same_file_outside() {
    let parent = vec![
        read("r1", OUTSIDE),
        read("r2", OUTSIDE),
        read("r3", "../other.txt"),
        say("Готово."),
    ];
    let mut session = Session::start(Fake::new(vec![(PARENT, parent)]), &asking());
    session.asked(Decision::AllowAlways).await;
    let other = session.asked(no()).await;
    assert!(other.summary.ends_with("other.txt"), "{}", other.summary);
    assert_eq!(questions(&session.turn().await), 0);
}

/// Without the consent "yes" answers the same question of the other agent, however it spells the
/// path; another file is another question.
#[tokio::test]
async fn the_same_read_of_two_agents_is_asked_once() {
    let tmp = project();
    let absolute = tmp.path().join("outside.txt").display().to_string();
    let starts = vec![runner("c1", "task-1"), agent("c2", "task-2")];
    let fake = Fake::new(vec![
        (PARENT, vec![calls(starts), say("Итог.")]),
        ("task-1", vec![read("r1", OUTSIDE), say("Готово.")]),
        (
            "task-2",
            vec![
                read("r1", &absolute),
                read("r2", "../other.txt"),
                say("Готово."),
            ],
        ),
    ]);
    let mut session = Session::start_in(tmp, fake, &asking());
    session.asked(Decision::Allow).await;
    session.asked(Decision::Allow).await;
    let first = session.asked(Decision::Allow).await;
    assert!(first.summary.ends_with("outside.txt"), "{}", first.summary);
    let other = session.asked(no()).await;
    assert!(other.summary.ends_with("other.txt"), "{}", other.summary);
    assert_eq!(questions(&session.turn().await), 0);
    for task in ["task-1", "task-2"] {
        assert_eq!(status(&session, task, 0), ToolStatus::Ok, "{task}");
    }
}

/// `/agents ask` takes back both the consent and a plain "yes" to the same file.
#[tokio::test]
async fn a_read_outside_is_asked_about_again_after_agents_ask() {
    for (answer, withdrawn) in [
        (Decision::Allow, false),
        (Decision::Allow, true),
        (Decision::AllowAlways, true),
    ] {
        let replies = vec![
            read("r1", OUTSIDE),
            hold(),
            read("r2", OUTSIDE),
            say("Готово."),
        ];
        let options = Options {
            rules: held(),
            ..asking()
        };
        let mut session = Session::start(one_runner(replies), &options);
        session.asked(Decision::Allow).await;
        session.asked(answer).await;
        // This question holds the agent meanwhile.
        let events = session
            .until(|e| matches!(e, Event::ApprovalRequested { .. }))
            .await;
        let Some(Event::ApprovalRequested { request_id, .. }) = events.last() else {
            unreachable!()
        };
        if withdrawn {
            session.op(Op::AgentsAsk);
        }
        session.op(Op::Approval {
            request_id: *request_id,
            decision: Decision::Allow,
        });
        if withdrawn {
            let again = session.asked(Decision::Allow).await;
            assert!(again.summary.ends_with("outside.txt"), "{}", again.summary);
        }
        assert_eq!(questions(&session.turn().await), 0);
        assert_eq!(status(&session, "task-1", 2), ToolStatus::Ok);
    }
}

/// A sandbox that works everywhere; only its policy matters here.
#[derive(Debug)]
struct Working;

impl SandboxBackend for Working {
    fn name(&self) -> &'static str {
        "working"
    }

    fn probe(&self, _: &dyn ProbeRunner) -> Availability {
        Availability::Available
    }

    fn wrap(&self, _: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError> {
        Ok(argv.to_vec())
    }
}

/// The consent given for work in the sandbox opens what the commands there can read, and no more:
/// a file the sandbox hides, and a directory that holds it, are asked about. Without the sandbox
/// it does not count.
#[tokio::test]
async fn the_consent_for_the_sandbox_opens_what_its_commands_can_read() {
    for active in [true, false] {
        let tmp = project();
        let above = tmp.path().file_name().unwrap().to_str().unwrap().to_owned();
        let hidden = tmp.path().join("hidden");
        std::fs::create_dir(&hidden).unwrap();
        std::fs::write(hidden.join("journal.txt"), "x\n").unwrap();
        let policy = SandboxPolicy {
            read_deny: vec![std::fs::canonicalize(&hidden).unwrap()],
            ..SandboxPolicy::default()
        };
        let mode = if active {
            SandboxMode::Auto
        } else {
            SandboxMode::Off
        };
        let sandbox = CommandSandbox::new(mode, policy, Arc::new(Working), &SystemProbeRunner);
        let options = Options {
            consent: Some(AgentConsent::InSandbox),
            sandbox: Arc::new(sandbox),
            ..asking()
        };
        let list = calls(vec![call("l1", "list_dir", &json!({"path": ".."}))]);
        let fake = one_agent(vec![
            read("r1", OUTSIDE),
            read("r2", "../hidden/journal.txt"),
            list,
            say("Готово."),
        ]);
        let mut session = Session::start_in(tmp, fake, &options);
        if !active {
            session.asked(Decision::Allow).await;
            assert_eq!(session.asked(no()).await.agent, CALL);
        }
        for part in ["journal.txt", above.as_str()] {
            let asked = session.asked(no()).await;
            assert!(asked.summary.ends_with(part), "{}", asked.summary);
            assert_eq!(asked.agent, if active { OTHER } else { CALL });
        }
        assert_eq!(questions(&session.turn().await), 0);
        let first = if active {
            ToolStatus::Ok
        } else {
            ToolStatus::Rejected
        };
        assert_eq!(status(&session, "task-1", 0), first);
    }
}
