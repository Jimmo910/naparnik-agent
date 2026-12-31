//! Agents from files: named in the question, narrowed, with quoted instructions.

#![cfg(test)]

use naparnik_core::workmate::{LoadOptions, Locations};

use super::code::{calls, command};
use super::*;

/// The agents of the project at `root`, which is trusted.
pub(super) fn catalog(root: &std::path::Path, files: &[(&str, &str)]) -> Arc<Catalog> {
    let dir = root.join(".workmate/agents");
    for (name, header) in files {
        std::fs::create_dir_all(&dir).unwrap();
        let text = format!("---\ndescription: Проверяет\n{header}\n---\nИщи ошибки.\nКратко.");
        std::fs::write(dir.join(format!("{name}.md")), text).unwrap();
    }
    let locations = Locations {
        project: root.to_owned(),
        ..Locations::default()
    };
    let options = LoadOptions {
        enabled: true,
        project_trusted: true,
        roles: roles(),
        ..LoadOptions::default()
    };
    let catalog = Catalog::load(&locations, options);
    assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
    Arc::new(catalog)
}

fn start(agent: &str, more: &serde_json::Value) -> Reply {
    let mut args = json!({"title": "T", "task": "task-1", "agent": agent});
    let more = more.as_object().unwrap().clone();
    args.as_object_mut().unwrap().extend(more);
    calls(vec![call("c1", "run_agent", &args)])
}

fn fake(first: Reply, agent: Vec<Reply>) -> Fake {
    Fake::new(vec![(PARENT, vec![first, say("Итог.")]), ("task-1", agent)])
}

fn text_sent(session: &Session, key: &str) -> String {
    match &session.fake.sent(key)[0].content {
        OutgoingContent::Text(text) => text.clone(),
        OutgoingContent::ToolResults(results) => panic!("{results:?}"),
    }
}

/// The role comes from the file, not from the call, and `tools` leaves only what it names: any
/// other call is refused without a question, also with confirmations off.
#[tokio::test]
async fn a_file_narrows_the_role_in_every_mode() {
    for confirmations in [Confirmations::Normal, Confirmations::SkipAll] {
        let tries = calls(vec![
            call("s1", "mcp__syntax-checker__validate", &json!({})),
            call("s2", "grep", &json!({"pattern": "one"})),
            command("s3", "echo 1"),
        ]);
        let first = start("Ревьюер", &json!({"role": "code"}));
        let options = Options {
            confirmations,
            agents: vec![("ревьюер", "role: run\ntools: read_*")],
            ..Options::default()
        };
        let mut session = Session::start(fake(first, vec![tries, say("Без них.")]), &options);
        assert_eq!(questions(&session.turn().await), 0);
        let refused = session.fake.results("task-1", 0);
        assert_eq!(refused.len(), 3);
        for refused in refused {
            assert_eq!(refused.status, ToolStatus::Rejected);
            assert_eq!(text_of(&refused), model_text::NOT_LISTED);
        }
        let result = result(&session);
        let label = "Agent (ревьюер (run): T)\nStatus: done\n";
        assert!(text_of(&result).starts_with(label), "{result:?}");
        let sent = &session.fake.sent("task-1")[0];
        let tools: Vec<&str> = sent.tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(tools, ["read_file"]);
        let text = text_sent(&session, "task-1");
        assert!(text.contains(model_text::RUN_INSTRUCTION), "{text}");
        assert!(text.contains("from the project's file "), "{text}");
        assert!(text.contains("\n> Ищи ошибки.\n> Кратко.\n"), "{text}");
        session.cleaned_up(&["conv-2"]).await;
    }
}

/// `command_output` comes with `run_command`, named or not, and never without it.
#[tokio::test]
async fn reading_a_cut_output_goes_with_the_commands() {
    let both = vec!["run_command", "command_output"];
    for (header, expected) in [
        ("role: run\ntools: run_command", both.clone()),
        ("role: code\ntools: run_command, command_output", both),
        ("role: run\ntools: read_file, *_output", vec!["read_file"]),
    ] {
        let options = Options {
            agents: vec![("a", header)],
            ..Options::default()
        };
        let tmp = code::repository();
        let first = start("a", &json!({}));
        let fake = fake(first, vec![say("Готово.")]);
        let mut session = Session::start_in(tmp, fake, &options);
        // The header may make the agent a code agent, whose copy is real Git.
        session.turn_git().await;
        let sent = &session.fake.sent("task-1")[0];
        let tools: Vec<&str> = sent.tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(tools, expected, "{header}");
    }
}

#[tokio::test]
async fn the_questions_name_the_agent() {
    let first = start("сборщик", &json!({}));
    let agent = vec![calls(vec![command("x1", "echo 1")]), say("Готово.")];
    let options = Options {
        agents: vec![("сборщик", "role: run")],
        ..asking()
    };
    let mut session = Session::start(fake(first, agent), &options);
    let asked = session.asked(Decision::Allow).await;
    assert_eq!(asked.summary, "сборщик (run): T");
    assert_eq!(asked.preview.as_deref(), Some("task-1"));
    let asked = session.asked(Decision::Allow).await;
    let reason = "агент \"сборщик: T\", run_command";
    assert!(asked.reason.starts_with(reason), "{}", asked.reason);
    assert_eq!(questions(&session.turn().await), 0);
}

/// The model sees the agents in the schema, those that can work here; without agents the schema
/// is as before.
#[tokio::test]
async fn the_schema_lists_the_agents_and_an_unknown_name_starts_nothing() {
    for agents in [vec![], vec![("ревьюер", ""), ("кодер", "role: code")]] {
        let some = !agents.is_empty();
        let options = Options { agents, ..asking() };
        let first = start("другой", &json!({"role": "research"}));
        let mut session = Session::start(fake(first, vec![]), &options);
        assert_eq!(questions(&session.turn().await), 0);
        let result = result(&session);
        assert_eq!(result.status, ToolStatus::Error);
        let text = text_of(&result);
        assert!(text.contains("there is no agent \"другой\""), "{text}");
        assert_eq!(text.contains("known: кодер, ревьюер"), some, "{text}");
        assert_eq!(session.fake.server().created, 1);

        let sent = &session.fake.sent(PARENT)[0];
        let tool = sent.tools.iter().find(|t| t.name == "run_agent").unwrap();
        let listed = tool.parameters["properties"]["agent"]["description"].as_str();
        assert_eq!(listed.is_some(), some);
        if let Some(listed) = listed {
            let line = "\n- ревьюер (project, research): Проверяет";
            assert!(listed.ends_with(line), "{listed}");
            // The project is no git repository.
            assert!(!listed.contains("кодер"), "{listed}");
        }
        let required = tool.parameters["required"].as_array().unwrap().len();
        assert_eq!(required, if some { 2 } else { 3 });
    }
}

#[test]
fn a_file_may_name_every_role_and_its_1c_tools() {
    let roles = roles();
    let names: Vec<&str> = roles.iter().map(|role| role.name).collect();
    assert_eq!(names, ["research", "run", "code"]);
    let has = |n: usize, tool: &str| roles[n].tools.iter().any(|t| t == tool);
    assert!((0..3).all(|n| has(n, "metadata_list") && has(n, "read_file")));
    for tool in ["run_command", "command_output"] {
        assert_eq!([0, 1, 2].map(|n| has(n, tool)), [false, true, true]);
    }
    assert_eq!([0, 1, 2].map(|n| has(n, "edit_file")), [false, false, true]);
}
