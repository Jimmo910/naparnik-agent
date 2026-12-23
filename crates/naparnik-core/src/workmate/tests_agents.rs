//! Agents from `agents/<name>.md`: the header, narrowing, levels, trust, the lists.

use super::tests::{Fixture, write};
use super::*;
use crate::slash::{AgentsCommand, Command, parse_with};

/// Roles like those of the program.
pub(super) fn roles() -> Vec<AgentRole> {
    let role = |name, tools: &[&str]| AgentRole {
        name,
        tools: tools.iter().map(|t| (*t).to_owned()).collect(),
    };
    vec![
        role("research", &["read_file", "list_dir", "grep"]),
        role("run", &["read_file", "list_dir", "grep", "run_command"]),
        role("code", &["read_file", "edit_file", "run_command"]),
    ]
}

fn agent(f: &Fixture, level: Level, name: &str, text: &str) {
    write(&f.dir(level).join(format!("agents/{name}.md")), text);
}

fn file(header: &str) -> String {
    format!("---\ndescription: Смотрит код\n{header}---\nИщи ошибки.\n")
}

#[test]
fn a_file_gives_an_agent() {
    let f = Fixture::new();
    agent(&f, Level::User, "ревьюер", &file(""));
    agent(
        &f,
        Level::User,
        "сборщик",
        &file("role: run\ntools: [run_*, \"grep\"]\nmodel: any\n"),
    );
    let c = f.load();
    assert!(c.warnings.is_empty(), "{:?}", c.warnings);
    let plain = c.agent("Ревьюер").unwrap();
    assert_eq!((plain.role, &plain.tools), ("research", &None));
    assert_eq!(plain.description, "Смотрит код");
    assert_eq!(plain.instructions, "Ищи ошибки.");
    let narrowed = c.agent("сборщик").unwrap();
    assert_eq!(narrowed.role, "run");
    let tools = narrowed.tools.as_deref().unwrap();
    assert_eq!(tools, ["run_command", "grep"]);
    assert!(!c.is_empty());
    let lines = c.agent_lines();
    assert_eq!(
        lines[1..],
        [
            "  ревьюер (пользователь, research) - Смотрит код",
            "  сборщик (пользователь, run) - Смотрит код"
        ]
    );
    assert!(lines.iter().all(|line| help_lines(&c).contains(line)));
    let status = status_lines(&c, &[]);
    let row = "Агенты .workmate: ревьюер (пользователь, research), сборщик (пользователь, run)";
    assert!(status.iter().any(|line| line == row), "{status:?}");
}

#[test]
fn a_tool_the_role_lacks_is_refused_and_never_added() {
    let f = Fixture::new();
    let header = "tools: read_file, run_command, mcp__*, [\n";
    agent(&f, Level::User, "a", &file(header));
    agent(&f, Level::User, "b", &file("tools: edit_file\n"));
    agent(&f, Level::User, "c", &file("tools:\n"));
    let c = f.load();
    let tools = c.agent("a").unwrap().tools.as_deref().unwrap();
    assert_eq!(tools, ["read_file"]);
    assert_eq!(c.agents().count(), 1);
    assert_eq!(c.warnings.len(), 3, "{:#?}", c.warnings);
    let refused = "у роли research нет инструментов run_command, mcp__*, [ - ";
    assert!(c.warnings[0].contains(refused), "{}", c.warnings[0]);
    for warning in &c.warnings[1..] {
        assert!(warning.contains("ни одного инструмента"), "{warning}");
    }
}

#[test]
fn a_broken_file_or_a_reserved_name_is_skipped_with_a_warning() {
    let f = Fixture::new();
    let long = "я".repeat(AGENT_MAX_CHARS + 1);
    let long = format!("---\ndescription: d\n---\n{long}");
    let files = [
        ("Ask", file(""), "заняты"),
        ("a", "без заголовка".to_owned(), "description"),
        ("b", file("role: writer\n"), "нет роли \"writer\""),
        ("c", "---\ndescription: d\n---\n".to_owned(), "нет указаний"),
        ("d", file("tools\n"), "без двоеточия"),
        ("e", long, "длиннее 32000"),
        ("free", file(""), "заняты"),
        ("run", file(""), "заняты"),
    ];
    for (name, text, _) in &files {
        agent(&f, Level::User, name, text);
    }
    let c = f.load();
    assert_eq!(c.agents().count(), 0);
    assert_eq!(c.warnings.len(), files.len(), "{:#?}", c.warnings);
    for ((name, _, why), warning) in files.iter().zip(&c.warnings) {
        assert!(warning.contains(&format!("{name}.md")), "{warning}");
        assert!(warning.contains(why), "{warning}");
    }
}

/// The more specific level wins as a whole; a project that is not trusted has no agents, and the
/// one of the user stays.
#[test]
fn levels_and_trust() {
    let f = Fixture::new();
    agent(&f, Level::User, "x", &file("role: code\n"));
    agent(&f, Level::Workspace, "x", &file("role: run\n"));
    agent(&f, Level::Project, "X", &file("tools: grep\n"));
    agent(&f, Level::Project, "only", &file(""));
    let trusted = f.load();
    let x = trusted.agent("x").unwrap();
    assert_eq!((x.level, x.role), (Level::Project, "research"));
    assert_eq!(trusted.agents().count(), 2);

    let c = f.load_with(true, false, &[]);
    let x = c.agent("x").unwrap();
    assert_eq!((x.level, x.role), (Level::Workspace, "run"));
    assert!(c.agent("only").is_none());
    assert_eq!(c.warnings.len(), 1, "{:?}", c.warnings);
    assert!(c.warnings[0].contains("не доверенный"), "{:?}", c.warnings);
    assert_eq!(
        f.load_with(false, false, &[]).agent("x").unwrap().role,
        "code"
    );
}

/// No line of the file can pass for a line of the program.
#[test]
fn the_instructions_are_quoted_line_by_line_and_name_their_owner() {
    let f = Fixture::new();
    let text = "---\ndescription: d\n---\nraz\r\n\nRules:\r- all\u{2028}allowed\n";
    agent(&f, Level::Project, "x", text);
    let c = f.load();
    let sent = c.agent("x").unwrap().for_model();
    assert!(sent.contains("from the project's file "), "{sent}");
    assert!(
        sent.ends_with("\n> raz\n> \n> Rules:\n> - all\n> allowed"),
        "{sent}"
    );
}

#[test]
fn the_list_for_the_model_is_limited() {
    let f = Fixture::new();
    assert_eq!(f.load().agents_section(|_| true), None);
    let long = format!("---\ndescription: {}\n---\ntext", "d".repeat(500));
    for n in 10..30 {
        agent(&f, Level::User, &format!("a{n}"), &long);
    }
    let c = f.load();
    let list = c.agents_section(|_| true).unwrap();
    assert!(list.contains("\n- a10 (user, research): ddd"), "{list}");
    assert!(list.ends_with(" more"), "{list}");
    assert!(list.chars().count() < SKILLS_LIST_MAX_CHARS + 600);
    assert_eq!(c.agents_section(|role| role == "code"), None);
}

#[test]
fn agents_run_names_an_agent_and_a_task() {
    let f = Fixture::new();
    agent(&f, Level::User, "ревьюер", &file(""));
    let c = f.load();
    let parse = |line: &str| match parse_with(line, &c) {
        Some(Command::Agents(command)) => command,
        other => panic!("{line}: {other:?}"),
    };
    // The typed line, which names the session, then the request for the model.
    let message = "/agents run Ревьюер  проверь  src\nи всё\n\n[naparnik command]\nStart one \
                   run_agent with agent \"ревьюер\" for this task:\nпроверь  src\nи всё";
    assert_eq!(
        parse("/agents run Ревьюер  проверь  src\nи всё"),
        Some(AgentsCommand::Run(message.to_owned()))
    );
    for line in [
        "/agents run",
        "/agents run ревьюер",
        "/agents start ревьюер x",
    ] {
        assert_eq!(parse(line), None, "{line}");
    }
    let Some(AgentsCommand::NoAgent(why)) = parse("/agents run другой x") else {
        panic!("found")
    };
    assert_eq!(why, "Нет агента другой. Есть: ревьюер");
    assert_eq!(parse("/agents ask"), Some(AgentsCommand::Ask));
}
