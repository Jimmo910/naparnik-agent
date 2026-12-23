//! Tests of the `.workmate` support. Every test builds its own home, workspace and project in a
//! temporary directory: the real `~/.workmate` is never read or written.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;

use super::*;
use crate::preamble::{
    InstructionFile, InstructionKind, InstructionSources, find_instruction_files,
};
use crate::slash::{self, Command};

pub(super) fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A home, a workspace and a project under one temporary directory.
pub(super) struct Fixture {
    _tmp: tempfile::TempDir,
    pub(super) home: PathBuf,
    pub(super) workspace: PathBuf,
    pub(super) project: PathBuf,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().to_path_buf();
        let f = Self {
            home: base.join("home"),
            workspace: base.join("ws"),
            project: base.join("ws/proj"),
            _tmp: tmp,
        };
        fs::create_dir_all(&f.home).unwrap();
        fs::create_dir_all(&f.project).unwrap();
        f
    }

    pub(super) fn locations(&self, workspace: bool) -> Locations {
        Locations {
            user: Some(self.home.clone()),
            workspace: workspace.then(|| self.workspace.clone()),
            project: self.project.clone(),
        }
    }

    pub(super) fn dir(&self, level: Level) -> PathBuf {
        self.locations(true).dir(level).unwrap()
    }

    pub(super) fn load_with(&self, workspace: bool, trusted: bool, tools: &[&str]) -> Catalog {
        Catalog::load(
            &self.locations(workspace),
            LoadOptions {
                enabled: true,
                project_trusted: trusted,
                tools: tools.iter().map(|t| (*t).to_owned()).collect(),
                cwd: self.project.join("src"),
                roles: super::tests_agents::roles(),
                protected: Vec::new(),
            },
        )
    }

    pub(super) fn load(&self) -> Catalog {
        self.load_with(true, true, &["read_file", "edit_file", "glob", "grep"])
    }
}

/// A user's `.workmate` with invented texts: Cyrillic command names and a skill directory with a
/// front matter.
fn demo_home(f: &Fixture) {
    let user = f.dir(Level::User);
    write(
        &user.join("commands/план.md"),
        "Придуманная для теста команда, задача: \"{{ARGUMENTS}}\"\n\nВторой абзац:\n1. Пункт",
    );
    write(
        &user.join("commands/объяснить.md"),
        "Ещё одна придуманная команда: {{ARGUMENTS|or \"без аргументов\"}}",
    );
    write(
        &user.join("skills/demo-navyk/SKILL.md"),
        "---\nname: demo-navyk\ndisplay_name: Демо-навык\ndescription: Придуманный навык для теста.\n---\n\n\n# Демо-навык\n\nИнструменты: GetMarkers и 1C_Find, Read.\n",
    );
}

pub(super) fn invoke(name: &str, args: &str) -> Invocation {
    Invocation {
        name: name.to_owned(),
        args: args.to_owned(),
    }
}

/// Every file under `dir` with its bytes, and every directory: a byte-for-byte picture.
pub(super) fn tree(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.insert(path.clone(), None);
                stack.push(path);
            } else {
                out.insert(path.clone(), Some(fs::read(&path).unwrap()));
            }
        }
    }
    out
}

#[test]
fn the_home_directory_gives_commands_and_skills() {
    let f = Fixture::new();
    demo_home(&f);
    let c = f.load();
    let names: Vec<&str> = c.commands().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["объяснить", "план"]);
    let skill = c.skill("demo-navyk").unwrap();
    assert_eq!(skill.title(), "Демо-навык");
    assert_eq!(skill.description(), "Придуманный навык для теста.");
    assert!(skill.body.starts_with("# Демо-навык"), "{}", skill.body);
    assert_eq!(skill.level, Level::User);
    // GetMarkers has no tool; 1C_Find needs a 1C project (metadata_list is not in the session).
    // Not a loading problem: no start warning; `/status` and `doctor` list it, and so does
    // an invocation of the skill.
    assert!(c.warnings.is_empty(), "{:?}", c.warnings);
    let note = c.tool_note(skill).unwrap();
    assert!(note.contains("1C_Find, GetMarkers"), "{note}");
    let status = status_lines(&c, &[]);
    assert_eq!(status.last(), Some(&note), "{status:?}");
    let invoked = c.expand(&invoke("demo-navyk", "")).unwrap();
    assert_eq!(invoked.warnings, vec![note]);
    // The model's `skill` tool gets no such warning.
    let for_model = c.expand_skill(skill, &BTreeMap::new(), "", false).unwrap();
    assert!(for_model.warnings.is_empty(), "{:?}", for_model.warnings);

    let cmd = slash::parse_with("/план сделать X", &c).unwrap();
    assert_eq!(cmd, Command::Workmate(invoke("план", "сделать X")));
    let Command::Workmate(call) = cmd else {
        unreachable!()
    };
    let e = c.expand(&call).unwrap();
    let first_line = "Придуманная для теста команда, задача: \"сделать X\"";
    assert!(e.text().starts_with(&format!("{first_line}\n")));
    assert_eq!(e.first_line(), first_line);
    // Names compare without case.
    assert!(matches!(
        slash::parse_with("/ПЛАН", &c),
        Some(Command::Workmate(_))
    ));
    let e = c.expand(&invoke("demo-navyk", "посмотри модуль")).unwrap();
    assert!(e.text().starts_with("# Демо-навык"));
    assert!(e.text().ends_with("\n\nпосмотри модуль"), "{}", e.text());
}

#[test]
fn arguments_placeholders() {
    assert_eq!(expand_arguments("a {{ARGUMENTS}} b", "x y"), "a x y b");
    assert_eq!(expand_arguments("{{ ARGUMENTS }}", "x"), "x");
    assert_eq!(expand_arguments("{{ARGUMENTS|or \"код\"}}", ""), "код");
    assert_eq!(expand_arguments("{{ARGUMENTS | or \"код\"}}", "мой"), "мой");
    assert_eq!(expand_arguments("{{ARGUMENTS}}", ""), "");
    // Other braces stay; inserted text is not scanned again.
    assert_eq!(
        expand_arguments("{{OTHER}} {x} {{ARGUMENTS}} {{", "{{ARGUMENTS}}"),
        "{{OTHER}} {x} {{ARGUMENTS}} {{"
    );
    assert_eq!(
        expand_arguments("{{ARGUMENTS|or 'x'}}", "a"),
        "{{ARGUMENTS|or 'x'}}"
    );
}

#[test]
fn three_levels_and_their_priority() {
    let f = Fixture::new();
    for (level, word) in [
        (Level::User, "user"),
        (Level::Workspace, "workspace"),
        (Level::Project, "project"),
    ] {
        let dir = f.dir(level);
        write(&dir.join("commands/same.md"), &format!("same from {word}"));
        write(&dir.join(format!("commands/{word}-only.md")), word);
        write(
            &dir.join("skills/same-skill/SKILL.md"),
            &format!("---\ndescription: {word}\n---\nbody {word}"),
        );
    }
    let c = f.load();
    let e = c.expand(&invoke("same", "")).unwrap();
    assert_eq!(e.text(), "same from project");
    assert_eq!(c.skill("same-skill").unwrap().body, "body project");
    assert_eq!(c.skill("same-skill").unwrap().level, Level::Project);
    assert_eq!(c.commands().count(), 4);
    // Without the workspace its level is skipped and the user's file is next.
    let c = f.load_with(false, true, &[]);
    assert_eq!(c.commands().count(), 3);
    assert!(!c.knows("workspace-only"));
    assert_eq!(c.levels[1].dir, None);
    // Without the project's file the workspace wins over the user.
    fs::remove_file(f.dir(Level::Project).join("commands/same.md")).unwrap();
    let c = f.load();
    assert_eq!(
        c.expand(&invoke("same", "")).unwrap().text(),
        "same from workspace"
    );
}

#[test]
fn directories_without_commands_or_skills_and_empty_ones() {
    let f = Fixture::new();
    fs::create_dir_all(f.dir(Level::User)).unwrap();
    write(&f.dir(Level::Project).join("WORKMATE.md"), "rules");
    let c = f.load();
    assert!(c.is_empty());
    assert!(c.warnings.is_empty(), "{:?}", c.warnings);
    assert_eq!(
        c.levels.iter().map(|l| l.exists).collect::<Vec<_>>(),
        [true, false, true]
    );
    assert_eq!(c.preamble_section(), None);
    // A `commands` that is a file, empty `skills`.
    write(&f.dir(Level::User).join("commands"), "not a directory");
    fs::create_dir_all(f.dir(Level::User).join("skills")).unwrap();
    let c = f.load();
    assert!(c.is_empty());
    assert_eq!(c.warnings.len(), 1, "{:?}", c.warnings);
}

#[test]
fn broken_files_give_one_warning_each() {
    let f = Fixture::new();
    let user = f.dir(Level::User);
    write(&user.join("commands/empty.md"), "  \n");
    fs::create_dir_all(user.join("commands")).unwrap();
    fs::write(user.join("commands/latin1.md"), b"\xff\xfe\xfa").unwrap();
    write(&user.join("commands/bom.md"), "\u{feff}с BOM {{ARGUMENTS}}");
    write(&user.join("commands/two words.md"), "x");
    write(&user.join("commands/notes.txt"), "not a command");
    write(&user.join("skills/empty/SKILL.md"), "");
    write(
        &user.join("skills/unclosed/SKILL.md"),
        "---\nname: x\ndescription: y\n",
    );
    write(
        &user.join("skills/nocolon/SKILL.md"),
        "---\nname x\n---\nbody",
    );
    write(&user.join("skills/plain/SKILL.md"), "no front matter");
    write(&user.join("skills/nofile/README.md"), "no SKILL.md");
    write(&user.join("skills/tooled/SKILL.md"), "x !tool('bad')");
    write(&user.join("skills/tooled/tools/bad.json"), "{not json");
    let c = f.load();
    let names: Vec<&str> = c.commands().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["bom"]);
    assert_eq!(c.expand(&invoke("bom", "a")).unwrap().text(), "с BOM a");
    let ids: Vec<&str> = c.skills().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["plain", "tooled"]);
    // empty.md, latin1.md, "two words.md", empty, unclosed, nocolon, bad.json.
    assert_eq!(c.warnings.len(), 7, "{:#?}", c.warnings);
    for (needle, count) in [
        ("пустой файл", 2),
        ("UTF-8", 1),
        ("нельзя набрать", 1),
        ("не закрыт", 1),
        ("без двоеточия", 1),
        ("JSON", 1),
    ] {
        let found = c.warnings.iter().filter(|w| w.contains(needle)).count();
        assert_eq!(found, count, "{needle}: {:#?}", c.warnings);
    }
}

#[test]
fn front_matter_keeps_unknown_keys_and_strips_quotes() {
    let (meta, body) = skills::parse("---\nname: \"a\"\nextra: 1: 2\n\n---\n\nBody\n").unwrap();
    assert_eq!(
        meta,
        [
            ("name".to_owned(), "a".to_owned()),
            ("extra".to_owned(), "1: 2".to_owned())
        ]
    );
    assert_eq!(body, "Body");
}

#[test]
fn built_in_commands_win_and_are_listed() {
    let f = Fixture::new();
    let project = f.dir(Level::Project);
    write(&project.join("commands/help.md"), "my help");
    write(&project.join("commands/Status.md"), "my status");
    write(&project.join("commands/exit.md"), "my exit");
    write(&project.join("commands/dup.md"), "the command");
    write(&project.join("skills/dup/SKILL.md"), "the skill");
    write(&project.join("skills/loop/SKILL.md"), "the skill");
    let c = f.load();
    assert_eq!(slash::parse_with("/help", &c), Some(Command::Help));
    assert_eq!(slash::parse_with("/exit", &c), Some(Command::Quit));
    assert_eq!(
        slash::parse_with("/Status", &c),
        Some(Command::Unknown("/Status".into()))
    );
    assert_eq!(c.expand(&invoke("dup", "")).unwrap().text(), "the command");
    assert_eq!(c.shadowed.len(), 5, "{:?}", c.shadowed);
    let help = help_lines(&c).join("\n");
    assert!(
        help.contains("/help") && help.contains("встроенная команда"),
        "{help}"
    );
    assert!(help.contains("так называется команда .workmate"), "{help}");
    let dup = format!("  {:<21} (проект) the command", "/dup");
    assert!(help.contains(&dup), "{help}");
}

#[test]
fn skill_variables_and_parameters() {
    let f = Fixture::new();
    write(
        &f.dir(Level::User).join("skills/s/SKILL.md"),
        "dir ${working_directory} in ${projectName}; file ${absolute_file_path}:${line}; ${} ${a b}",
    );
    let c = f.load();
    let err = c.expand(&invoke("s", "посмотри")).unwrap_err();
    assert_eq!(
        err,
        ExpandError::MissingVariables {
            skill: "s".into(),
            names: vec!["absolute_file_path".into(), "line".into()]
        }
    );
    let shown = err.to_string();
    assert!(shown.contains("${absolute_file_path}, ${line}"), "{shown}");
    let e = c
        .expand(&invoke(
            "s",
            "absolute_file_path=/p/a.bsl;line=3 -- посмотри",
        ))
        .unwrap();
    let cwd = f.project.join("src").display().to_string();
    assert_eq!(
        e.text(),
        format!("dir {cwd} in proj; file /p/a.bsl:3; ${{}} ${{a b}}\n\nпосмотри")
    );
    // Parameters alone, and text that only looks like them.
    assert_eq!(
        parse_params("a=1;b=2").unwrap().0,
        BTreeMap::from([("a".into(), "1".into()), ("b".into(), "2".into())])
    );
    assert_eq!(parse_params("сделай x=1 тут").unwrap().1, "сделай x=1 тут");
    assert_eq!(
        parse_params("-- текст"),
        Ok((BTreeMap::new(), "текст".into()))
    );
}

pub(super) fn tool_skill(f: &Fixture, level: Level) {
    let dir = f.dir(level).join("skills/t");
    write(
        &dir.join("SKILL.md"),
        "A !tool('read') B !tool(\"git\") C !tool('none') D !tool('edit')",
    );
    write(
        &dir.join("tools/read.json"),
        r#"{"name": "Read", "arguments": {"path": "a.bsl"}}"#,
    );
    write(
        &dir.join("tools/git.json"),
        r#"{"name": "JGit", "arguments": {}}"#,
    );
    write(
        &dir.join("tools/edit.json"),
        r#"{"name": "Edit", "arguments": {}}"#,
    );
}

#[test]
fn tool_calls_mapped_unmapped_and_untrusted() {
    let f = Fixture::new();
    tool_skill(&f, Level::User);
    let c = f.load();
    let e = c.expand(&invoke("t", "")).unwrap();
    let calls = e.tool_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        (calls[0].tool.as_str(), &calls[0].arguments),
        ("read_file", &json!({"path": "a.bsl"}))
    );
    assert_eq!(
        e.render(&["<file>".to_owned()]),
        "A <file> B [tool JGit is not available in naparnik] C [tool none is not available in \
         naparnik] D [tool Edit is not available in naparnik]"
    );
    assert_eq!(e.warnings.len(), 3, "{:?}", e.warnings);
    assert_eq!(e.text(), e.render(&[]).replace("<file>", ""));
    assert!(e.text().starts_with("A [tool Read was not run] B"));

    // The same skill at the project level of an untrusted project runs nothing.
    let f = Fixture::new();
    tool_skill(&f, Level::Project);
    let c = f.load_with(true, false, &["read_file"]);
    let e = c.expand(&invoke("t", "")).unwrap();
    assert!(e.tool_calls().is_empty());
    assert!(
        e.text()
            .starts_with("A [tool Read is not available in naparnik] B")
    );
    assert!(
        e.warnings.iter().any(|w| w.contains("не доверенный")),
        "{:?}",
        e.warnings
    );
    // Trusted: it runs.
    let c = f.load_with(true, true, &["read_file"]);
    assert_eq!(c.expand(&invoke("t", "")).unwrap().tool_calls().len(), 1);
}

#[tokio::test]
async fn the_skill_tool_returns_the_body_for_the_model() {
    use crate::tool::{Tool, ToolContext, ToolOutcome};
    let f = Fixture::new();
    tool_skill(&f, Level::User);
    write(
        &f.dir(Level::User).join("skills/v/SKILL.md"),
        "line ${line}",
    );
    let c = std::sync::Arc::new(f.load_with(true, true, &["read_file"]));
    let tool = SkillTool::new(c.clone());
    let ctx = ToolContext::new(f.project.clone(), f.project.clone());
    let out = tool.run(json!({"id": "t"}), &ctx).await;
    assert_eq!(out.status, ToolOutcome::Ok);
    assert!(
        out.text.starts_with(
            "A [call the tool read_file with the arguments {\"path\":\"a.bsl\"} and use its result here] B"
        ),
        "{}",
        out.text
    );
    let out = tool.run(json!({"id": "v"}), &ctx).await;
    assert_eq!(out.status, ToolOutcome::Error);
    assert!(out.text.contains("${line}"), "{}", out.text);
    let out = tool.run(json!({"id": "v", "params": "line=7"}), &ctx).await;
    assert_eq!(out.text, "line 7");
    let out = tool
        .run(json!({"id": "v", "params": {"line": 8}}), &ctx)
        .await;
    assert_eq!(out.text, "line 8");
    let out = tool.run(json!({"id": "nope"}), &ctx).await;
    assert_eq!(out.status, ToolOutcome::Error);
}

#[test]
fn disabled_reads_nothing() {
    let f = Fixture::new();
    demo_home(&f);
    let c = Catalog::load(
        &f.locations(true),
        LoadOptions {
            enabled: false,
            ..LoadOptions::default()
        },
    );
    assert!(c.is_empty() && c.levels.is_empty() && c.warnings.is_empty());
    assert_eq!(
        slash::parse_with("/план x", &c),
        Some(Command::Unknown("/план x".into()))
    );
    let lines = status_lines(&c, &[]);
    assert!(
        lines.iter().any(|l| l.contains("enabled = false")),
        "{lines:?}"
    );
}

#[test]
fn loop_tasks_may_be_workmate_commands() {
    use crate::loops::{LoopCommand, parse_command, parse_command_with};
    let f = Fixture::new();
    demo_home(&f);
    let c = f.load();
    assert_eq!(
        parse_command_with("/план x", &c),
        LoopCommand::Start {
            interval: None,
            task: "/план x".into()
        }
    );
    assert!(matches!(
        parse_command("5m /план x"),
        LoopCommand::Invalid(_)
    ));
}

#[test]
fn preamble_section_lists_skills_and_tool_names() {
    let f = Fixture::new();
    demo_home(&f);
    let section = f.load().preamble_section().unwrap();
    assert_eq!(
        section,
        "Skills from .workmate directories: when the task matches a description, call the tool \
         skill with the id to get the full instructions of the skill.\n\
         - demo-navyk: Придуманный навык для теста.\n\
         Tool names in .workmate skills and commands: Read = read_file, Edit = edit_file, \
         Glob = glob, SearchText = grep. Not available here: TodoWrite, 1C_Find, GetMarkers, JGit \
         (for git, use run_command with git)."
    );
    // Many skills: the list stops at the cap with "and N more".
    let f = Fixture::new();
    for n in 0..100 {
        write(
            &f.dir(Level::User).join(format!("skills/s{n:03}/SKILL.md")),
            &format!("---\ndescription: {}\n---\nx", "d".repeat(50)),
        );
    }
    let section = f.load().preamble_section().unwrap();
    assert!(section.contains("- ... and "), "{section}");
    assert!(section.chars().count() < SKILLS_LIST_MAX_CHARS + 600);
}

/// The full order of the instruction files: user, workspace, then per directory from the root
/// down to the cwd AGENTS.md -> .workmate/WORKMATE.md; `NAPARNIK.md` is read nowhere.
#[test]
fn instruction_files_in_the_full_order() {
    let f = Fixture::new();
    let config = f.home.join("config/naparnik");
    let cwd = f.project.join("sub");
    write(&f.dir(Level::User).join("WORKMATE.md"), "1 user workmate");
    write(&config.join("NAPARNIK.md"), "2 user naparnik");
    write(
        &f.dir(Level::Workspace).join("WORKMATE.md"),
        "3 workspace workmate",
    );
    write(&f.workspace.join("AGENTS.md"), "above the root: never");
    write(&f.project.join("AGENTS.md"), "4 root agents");
    write(
        &f.dir(Level::Project).join("WORKMATE.md"),
        "5 root workmate",
    );
    write(&f.project.join("NAPARNIK.md"), "6 root naparnik");
    write(&cwd.join("AGENTS.md"), "7 sub agents");
    write(&cwd.join(".workmate/WORKMATE.md"), "8 sub workmate");
    write(&cwd.join("NAPARNIK.md"), "9 sub naparnik");
    let locations = f.locations(true);
    let sources = InstructionSources {
        project_root: &f.project,
        cwd: &cwd,
        user_config_dir: &config,
        workmate: Some(&locations),
        protected: &[],
    };
    let files = find_instruction_files(&sources);
    let texts: Vec<&str> = files.iter().map(|f| f.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "1 user workmate",
            "3 workspace workmate",
            "4 root agents",
            "5 root workmate",
            "7 sub agents",
            "8 sub workmate",
        ]
    );
    let kinds: Vec<InstructionKind> = files.iter().map(|f| f.kind).collect();
    assert_eq!(kinds[0], InstructionKind::Workmate(Level::User));
    assert_eq!(kinds[1], InstructionKind::Workmate(Level::Workspace));
    assert_eq!(kinds[2], InstructionKind::Agents);
    assert_eq!(kinds[3], InstructionKind::Workmate(Level::Project));
    // The preamble keeps this order, each file under its path.
    let mut facts = crate::preamble::PreambleFacts::detect(
        &cwd,
        &f.project,
        crate::config::PermissionMode::Plan,
        Vec::new(),
    );
    facts.workmate = Some("WM-SECTION".into());
    let p = crate::preamble::build_preamble(&facts, &files);
    let mut last = 0;
    for file in &files {
        let at = p
            .find(&format!("### File {}\n{}", file.path.display(), file.text))
            .unwrap();
        assert!(at > last, "{p}");
        last = at;
    }
    assert!(p.contains("\n\nWM-SECTION\n\nProject instructions (files AGENTS.md and .workmate/WORKMATE.md, in this order"), "{p}");
    assert!(!p.contains("naparnik\n"), "{p}");
    // Switched off: no WORKMATE.md at any level, AGENTS.md still read.
    let off = find_instruction_files(&InstructionSources {
        workmate: None,
        ..sources
    });
    let texts: Vec<&str> = off.iter().map(|f| f.text.as_str()).collect();
    assert_eq!(texts, ["4 root agents", "7 sub agents"]);
    let lines = status_lines(&f.load(), &files);
    assert!(lines[0].starts_with("Правила: "), "{lines:?}");
    assert!(
        lines[0].ends_with("(WORKMATE.md, пользователь, 15 симв.)"),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with(".workmate (рабочая область): ")),
        "{lines:?}"
    );
    let _: &[InstructionFile] = &files;
}

#[test]
fn loading_never_creates_or_changes_anything() {
    let f = Fixture::new();
    demo_home(&f);
    tool_skill(&f, Level::Project);
    write(&f.dir(Level::Project).join("WORKMATE.md"), "rules");
    let before_home = tree(&f.home);
    let before_ws = tree(&f.workspace);
    let c = f.load();
    for call in [
        invoke("план", "x"),
        invoke("t", ""),
        invoke("demo-navyk", ""),
    ] {
        c.expand(&call).unwrap();
    }
    let locations = f.locations(true);
    find_instruction_files(&InstructionSources {
        project_root: &f.project,
        cwd: &f.project,
        user_config_dir: &f.home,
        workmate: Some(&locations),
        protected: &[],
    });
    // A project without any .workmate stays without one.
    let bare = Fixture::new();
    bare.load();
    assert!(!bare.dir(Level::Project).exists() && !bare.dir(Level::User).exists());
    assert_eq!(tree(&f.home), before_home);
    assert_eq!(tree(&f.workspace), before_ws);
}

/// A rules file, command or skill that the session's guard calls protected is not read, with the
/// warning of secret files; what is not protected still loads.
#[test]
fn a_protected_file_is_not_loaded() {
    let f = Fixture::new();
    let user = f.dir(Level::User);
    write(&user.join("WORKMATE.md"), "user rules");
    write(&user.join("commands/c.md"), "text");
    write(&user.join("skills/s/SKILL.md"), "body");
    write(&f.project.join("AGENTS.md"), "root agents");
    write(&f.dir(Level::Project).join("commands/p.md"), "text");
    let protected = vec![user, f.project.join("AGENTS.md")];
    let found = crate::preamble::collect_instruction_files(&InstructionSources {
        project_root: &f.project,
        cwd: &f.project,
        user_config_dir: &f.home,
        workmate: Some(&f.locations(false)),
        protected: &protected,
    });
    assert!(found.files.is_empty(), "{:?}", found.files);
    let catalog = Catalog::load(
        &f.locations(false),
        LoadOptions {
            enabled: true,
            protected,
            ..LoadOptions::default()
        },
    );
    let commands: Vec<&str> = catalog.commands().map(|c| c.name.as_str()).collect();
    assert_eq!(commands, ["p"]);
    assert!(!catalog.has_skills());
    for (warnings, count) in [(&found.warnings, 2), (&catalog.warnings, 2)] {
        let refused = warnings.iter().filter(|w| w.contains("файл с секретами"));
        assert_eq!(refused.count(), count, "{warnings:#?}");
    }
}
