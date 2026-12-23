//! Skills in the open format Agent Skills from `.agents/skills` and `.claude/skills`
//! (`agent_skills.rs`, `header.rs`). The skills here are written for the tests.

use std::path::{Path, PathBuf};

use serde_json::json;

use super::agent_skills::fill;
use super::tests::{Fixture, invoke, write};
use super::*;
use crate::config::{PermissionMode, PermissionRules};
use crate::permissions::{PermissionPolicy, PolicyDecision};
use crate::protocol::Risk;
use crate::sandbox::policy::protected_with_home_secrets;
use crate::slash::{self, Command};
use crate::tool::{PathAccess, Tool, ToolContext, ToolOutcome};

const FORM: &str = "---\n\
    # comment\n\
    name: form-add\n\
    description: >-\n  Добавляет форму: пустую\n  или по образцу.\n\n  Для объектов 1С.\n\
    argument-hint: \"[имя]\"\n\
    allowed-tools:\n  - Bash\n  - Read\n\
    tags: [forms, 1c]\n\
    metadata:\n  description: not this one\n  version: \"1.0\"\n\
    ---\n\n\
    # Форма\n\n\
    Run \"${CLAUDE_SKILL_DIR}/scripts/add.ps1\" with ${OTHER}; !`date` stays.\n";

fn skill_dir(base: &Path, root: &str, name: &str) -> PathBuf {
    base.join(root).join("skills").join(name)
}

fn skill(base: &Path, root: &str, name: &str, text: &str) {
    write(&skill_dir(base, root, name).join("SKILL.md"), text);
}

fn simple(about: &str) -> String {
    format!("---\ndescription: {about}\n---\nbody {about}")
}

fn dir_note(dir: &Path) -> String {
    format!(
        "[The directory of this skill is {}: relative paths in the skill start there.]",
        dir.display()
    )
}

fn header_of(header: &str) -> Vec<(String, String)> {
    header::read(&format!("---\n{header}\n---\nbody"))
        .unwrap()
        .0
}

#[tokio::test]
async fn a_skill_is_listed_and_called_by_name_and_by_the_tool() {
    let f = Fixture::new();
    skill(&f.project, ".claude", "form-add", FORM);
    let c = f.load();
    assert!(c.warnings.is_empty(), "{:?}", c.warnings);

    let help = help_lines(&c).join("\n");
    let about = "Добавляет форму: пустую или по образцу. Для объектов 1С.";
    let line = format!(
        "Навыки Agent Skills: (/имя текст)\n  {:<21} (проект, .claude) {about}",
        "/form-add"
    );
    assert!(help.contains(&line), "{help}");
    let status = status_lines(&c, &[]).join("\n");
    assert!(
        status.contains("Навыки Agent Skills: проект, .claude: 1"),
        "{status}"
    );
    let section = c.preamble_section().unwrap();
    assert!(
        section.starts_with("Skills: when")
            && section.contains(&format!("- form-add [text]: {about}\n")),
        "{section}"
    );

    let dir = skill_dir(&f.project, ".claude", "form-add");
    let body = format!(
        "# Форма\n\nRun \"{}/scripts/add.ps1\" with ${{OTHER}}; !`date` stays.\n\n{}",
        dir.display(),
        dir_note(&dir)
    );
    let Some(Command::Workmate(call)) = slash::parse_with("/form-add Номенклатура a=1", &c)
    else {
        panic!("not a skill");
    };
    let sent = c.expand(&call).unwrap();
    assert_eq!(sent.text(), format!("{body}\n\nНоменклатура a=1"));
    assert_eq!(sent.first_line(), "# Форма");
    assert!(sent.warnings.is_empty() && sent.tool_calls().is_empty());

    let tool = SkillTool::new(std::sync::Arc::new(c));
    let ctx = ToolContext::new(f.project.clone(), f.project.clone());
    let out = tool.run(json!({"id": "form-add"}), &ctx).await;
    assert_eq!((out.status, out.text), (ToolOutcome::Ok, body));
}

#[test]
fn values_of_a_header_in_all_forms() {
    let read = header_of(
        "name: 'it''s'\ndescription: \"a \\\"b\\\"\n  c\" # note\nplain: one: two\n  three # note\n\
         literal: |\n  first\n    second: x\nnext:\n  on the next line\nempty:\nlist:\n- a\n- b: c\n\
         flow: [a, b]\nmap: {a: b}\nnested:\n  key: value\nno colon here\nlast: https://example.com/a#b",
    );
    let expected = [
        ("name", "it's"),
        ("description", "a \"b\" c"),
        ("plain", "one: two three"),
        ("literal", "first second: x"),
        ("next", "on the next line"),
        ("last", "https://example.com/a#b"),
    ];
    let read: Vec<(&str, &str)> = read.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(read, expected);
    // Windows line ends.
    let (meta, body) = header::read("---\r\nname: a\r\n---\r\none\r\ntwo\r\n").unwrap();
    assert_eq!(meta, [("name".to_owned(), "a".to_owned())]);
    assert_eq!(body, "one\ntwo");
}

#[test]
fn placeholders() {
    let dir = r"C:\Общие файлы\навык";
    let body = "${CLAUDE_SKILL_DIR}/a $ARGUMENTS ${ARGUMENTS} $ARGUMENTS[0] $ARGUMENTS_X $1 $";
    let (text, used) = fill(body, dir, "x $ARGUMENTS");
    assert!(used);
    assert_eq!(
        text,
        r"C:\Общие файлы\навык/a x $ARGUMENTS ${ARGUMENTS} $ARGUMENTS[0] $ARGUMENTS_X $1 $"
    );
    assert_eq!(fill("a ${B}", dir, "x"), ("a ${B}".to_owned(), false));
}

/// The arguments take the place of `$ARGUMENTS` instead of following the text; the form of
/// `exec --skill` (`-- task`) is understood.
#[test]
fn arguments_in_the_text() {
    let f = Fixture::new();
    skill(
        &f.home,
        ".agents",
        "a",
        "---\ndescription: d\n---\nDo <$ARGUMENTS>.",
    );
    let c = f.load();
    let note = dir_note(&skill_dir(&f.home, ".agents", "a"));
    for (args, filled) in [("x y", "x y"), (" -- x", "x"), (" -- ", ""), ("", "")] {
        let text = c.expand(&invoke("a", args)).unwrap().text();
        assert_eq!(text, format!("Do <{filled}>.\n\n{note}"), "{args:?}");
    }
}

/// `.workmate`, `.agents`, `.claude` of the project, then `.workmate` and `.agents` of the user;
/// each one that loses is named in `/help`.
#[test]
fn precedence() {
    let f = Fixture::new();
    let places = [
        (&f.home, ".agents"),
        (&f.home, ".workmate"),
        (&f.project, ".claude"),
        (&f.project, ".agents"),
        (&f.project, ".workmate"),
    ];
    for (n, (base, root)) in places.into_iter().enumerate() {
        skill(base, root, "same", &simple(&format!("number {n}")));
        let c = f.load();
        assert_eq!(c.skill("same").unwrap().body, format!("body number {n}"));
        assert_eq!(c.shadowed.len(), n, "{:?}", c.shadowed);
        let winner = skill_dir(base, root, "same").join("SKILL.md");
        let why = format!("важнее навык с тем же именем {}", winner.display());
        let named = help_lines(&c).iter().filter(|l| l.contains(&why)).count();
        assert_eq!(named, n);
    }
    // A command and a built-in command come before any skill.
    write(&f.home.join(".workmate/commands/same.md"), "command");
    skill(&f.project, ".agents", "help", &simple("d"));
    let c = f.load();
    assert!(c.skill("same").is_none() && c.skill("help").is_none());
    let help = help_lines(&c).join("\n");
    assert!(help.contains("так называется команда .workmate"), "{help}");
    assert!(help.contains("так называется встроенная команда"), "{help}");
}

#[test]
fn a_project_without_trust_gives_none() {
    let f = Fixture::new();
    skill(&f.project, ".agents", "a", &simple("project"));
    skill(&f.project, ".claude", "c", &simple("project"));
    skill(&f.home, ".agents", "a", &simple("user"));
    let c = f.load_with(true, false, &[]);
    let found: Vec<(&str, &str)> = c.skills().map(|s| (s.id.as_str(), &*s.body)).collect();
    assert_eq!(found, [("a", "body user")]);
    assert_eq!(c.warnings.len(), 2, "{:?}", c.warnings);
    for (warning, root) in c.warnings.iter().zip([".claude", ".agents"]) {
        assert!(warning.contains("проект не доверенный"), "{warning}");
        assert!(warning.contains(root), "{warning}");
    }
}

#[test]
fn a_skill_without_a_description_is_skipped_with_the_reason() {
    let f = Fixture::new();
    skill(&f.home, ".agents", "none", "---\nname: none\n---\nbody");
    skill(
        &f.home,
        ".agents",
        "list",
        "---\ndescription:\n  - a\n---\nbody",
    );
    skill(&f.home, ".agents", "plain", "no header");
    skill(&f.home, ".agents", "open", "---\ndescription: d\n");
    let c = f.load();
    assert!(!c.has_skills());
    assert_eq!(c.warnings.len(), 4, "{:?}", c.warnings);
    for (warning, why) in c.warnings.iter().zip([
        "нет description",
        "нет description",
        "не закрыт",
        "нет description",
    ]) {
        assert!(warning.contains(why), "{warning}");
    }
}

/// The name of the header counts, else the one of the directory; the user's `.claude` is not
/// looked at.
#[test]
fn russian_names_and_paths_with_spaces() {
    let f = Fixture::new();
    let named = "---\nname: печать\ndescription: d\n---\n${CLAUDE_SKILL_DIR}";
    skill(&f.project, ".agents", "Печатные формы", named);
    skill(&f.project, ".agents", "отчёт", &simple("d"));
    skill(&f.project, ".agents", "two words", &simple("d"));
    skill(&f.home, ".claude", "hidden", &simple("d"));
    let c = f.load();
    let ids: Vec<&str> = c.skills().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["отчёт", "печать"]);
    assert_eq!(c.warnings.len(), 1, "{:?}", c.warnings);
    assert!(c.warnings[0].contains("two words"), "{:?}", c.warnings);
    let dir = skill_dir(&f.project, ".agents", "Печатные формы");
    let text = c.expand(&invoke("ПЕЧАТЬ", "")).unwrap().text();
    assert_eq!(text, format!("{}\n\n{}", dir.display(), dir_note(&dir)));
}

/// Many skills: all are in the list, their descriptions cut alike or left out.
#[test]
fn no_skill_is_missing_in_the_list_of_the_model() {
    for (count, cut) in [(81, true), (250, false)] {
        let f = Fixture::new();
        for n in 0..count {
            let name = format!("some-skill-{n:02}");
            skill(&f.home, ".agents", &name, &simple(&"d".repeat(150)));
        }
        let section = f.load().preamble_section().unwrap();
        let lines: Vec<&str> = section.lines().filter(|l| l.starts_with("- ")).collect();
        assert_eq!(lines.len(), count, "{section}");
        assert!(lines.iter().all(|l| l.ends_with("d…") == cut), "{section}");
        let chars: usize = lines.iter().map(|l| l.chars().count()).sum();
        assert!(
            chars > SKILLS_LIST_MAX_CHARS && chars <= OPEN_SKILLS_LIST_MAX_CHARS,
            "{chars}"
        );
    }
}

/// No closed place of the sandbox holds the directories that are read, so their scripts can be
/// read and run; `~/.claude` is one.
#[test]
fn the_directories_are_open_in_the_sandbox() {
    let f = Fixture::new();
    let closed = protected_with_home_secrets(&[], Some(&f.home));
    let is_closed = |dir: PathBuf| closed.iter().any(|c| dir.starts_with(c));
    assert!(!is_closed(f.home.join(".agents/skills")));
    assert!(!is_closed(f.project.join(".agents/skills")));
    assert!(!is_closed(f.project.join(".claude/skills")));
    assert!(is_closed(f.home.join(".claude/skills")));
}

#[cfg(unix)]
#[test]
fn links_are_checked_as_in_workmate() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let outside = f.home.join("outside");
    write(&outside.join("s/SKILL.md"), &simple("outside"));
    // A whole directory out of the project: one warning; one skill out of it: another.
    std::fs::create_dir_all(f.project.join(".claude")).unwrap();
    symlink(&outside, f.project.join(".claude/skills")).unwrap();
    skill(&f.project, ".agents", "own", &simple("own"));
    symlink(outside.join("s"), f.project.join(".agents/skills/s")).unwrap();
    let c = f.load();
    let ids: Vec<&str> = c.skills().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["own"]);
    assert_eq!(c.warnings.len(), 2, "{:?}", c.warnings);
    let refused = |w: &String| w.contains("ссылка ведёт за пределы проекта");
    assert!(c.warnings.iter().all(refused), "{:?}", c.warnings);

    // `.claude/skills` as a link to `.agents/skills`: the same files, nothing is lost.
    let f = Fixture::new();
    skill(&f.project, ".agents", "own", &simple("own"));
    std::fs::create_dir_all(f.project.join(".claude")).unwrap();
    symlink(
        f.project.join(".agents/skills"),
        f.project.join(".claude/skills"),
    )
    .unwrap();
    let c = f.load();
    assert_eq!(c.skills().count(), 1);
    assert!(c.shadowed.is_empty() && c.warnings.is_empty());
}

#[tokio::test]
async fn a_skill_kept_from_the_model_is_only_for_the_user() {
    let f = Fixture::new();
    let own = "---\ndescription: d\ndisable-model-invocation: true\n---\nDeploy.";
    skill(&f.home, ".agents", "own", own);
    let c = f.load();
    assert!(!c.has_skills() && c.preamble_section().is_none());
    assert!(help_lines(&c).join("\n").contains("/own"));
    let text = c.expand(&invoke("own", "")).unwrap().text();
    assert!(text.starts_with("Deploy."), "{text}");

    skill(&f.home, ".agents", "shown", &simple("d"));
    write(&f.home.join(".workmate/skills/old/SKILL.md"), own);
    let c = f.load();
    let section = c.preamble_section().unwrap();
    // Only the open skill is kept, and only the open one that is listed is marked.
    assert!(!section.contains("- own"), "{section}");
    assert!(section.contains("- shown [text]: d\n"), "{section}");
    assert!(section.contains("- old: d\n"), "{section}");
    let tool = SkillTool::new(std::sync::Arc::new(c));
    let ctx = ToolContext::new(f.project.clone(), f.project.clone());
    let out = tool.run(json!({"id": "own"}), &ctx).await;
    assert_eq!(out.status, ToolOutcome::Error);
    assert!(
        out.text.contains("disable-model-invocation"),
        "{}",
        out.text
    );
}

#[test]
fn another_name_in_the_header_is_told_in_the_status_only() {
    let f = Fixture::new();
    let named = |name: &str| format!("---\nname: {name}\ndescription: d\n---\nbody");
    skill(&f.home, ".agents", "folder", &named("other"));
    skill(&f.home, ".agents", "spaced", &named("two words"));
    skill(&f.home, ".agents", "hidden", &named("a\u{200b}b"));
    skill(&f.home, ".agents", "same", &named("same"));
    let c = f.load();
    assert!(c.warnings.is_empty(), "{:?}", c.warnings);
    let ids: Vec<&str> = c.skills().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["hidden", "other", "same", "spaced"]);
    let status = status_lines(&c, &[]);
    for (folder, why) in [
        ("folder", "не совпадает с каталогом, вызывается как /other"),
        ("spaced", "не годится для команды, вызывается как /spaced"),
        ("hidden", "не годится для команды, вызывается как /hidden"),
    ] {
        let file = skill_dir(&f.home, ".agents", folder).join("SKILL.md");
        let line = format!("навыки: {}: имя в заголовке {why}", file.display());
        assert!(status.contains(&line), "{line}\n{status:?}");
    }
    assert_eq!(
        status
            .iter()
            .filter(|l| l.contains("имя в заголовке"))
            .count(),
        3
    );
}

/// A skill too long for a result is cut at its end, and the model hears from which line of its
/// file to read on, also when a filled-in value has several lines.
#[tokio::test]
async fn a_long_skill_is_cut_at_the_end_with_the_line_to_read_on() {
    let f = Fixture::new();
    let body: String = (1..=200)
        .map(|n| format!("step {n} $ARGUMENTS\n"))
        .collect();
    let text = format!("---\ndescription: d\n---\n\n{body}");
    skill(&f.project, ".claude", "long", &text);
    let dir = skill_dir(&f.project, ".claude", "long");
    let tool = SkillTool::new(std::sync::Arc::new(f.load()));
    let mut ctx = ToolContext::new(f.project.clone(), f.project.clone());
    ctx.limits.max_output_chars = 1000;
    let params = json!({"id": "long", "params": "one\ntwo"});
    let out = tool.run(params, &ctx).await.text;
    assert!(out.chars().count() <= 1000, "{out}");
    assert!(out.starts_with("step 1 one\ntwo\nstep 2 "), "{out}");
    assert!(out.contains(&dir_note(&dir)), "{out}");
    let sent = out.matches("step ").count();
    // More than a few lines go, and only whole ones.
    assert!(
        sent > 20 && out.contains(&format!("step {sent} one\ntwo")),
        "{out}"
    );
    let file = dir.join("SKILL.md");
    let next = text
        .lines()
        .position(|line| line == format!("step {} $ARGUMENTS", sent + 1))
        .unwrap()
        + 1;
    let place = format!("{} from line {next}", file.display());
    assert!(out.contains(&place), "{place}\n{out}");
}

/// Text hidden in tag characters does not reach the list for the model; an emoji does, whole.
#[test]
fn descriptions_lose_hidden_text_and_keep_emoji() {
    let f = Fixture::new();
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
    let about = format!("Формы\u{e0072}\u{e006d} {family}");
    skill(&f.home, ".agents", "open", &simple(&about));
    write(
        &f.dir(Level::User).join("skills/own/SKILL.md"),
        &simple(&about),
    );
    let section = f.load().preamble_section().unwrap();
    let shown = format!("Формы {family}");
    assert_eq!(section.matches(&shown).count(), 2, "{section}");
    assert!(!section.contains('\u{e0072}'), "{section}");
}

/// A byte order mark and Windows line ends are read; wrong UTF-8 and a name with a bidi
/// character are not; invisible characters leave the descriptions.
#[test]
fn odd_files_of_open_skills() {
    let f = Fixture::new();
    let windows = "\u{feff}---\r\ndescription: a\u{202e}b\u{200b}c\r\n---\r\none\r\ntwo\r\n";
    skill(&f.home, ".agents", "windows", windows);
    skill(&f.home, ".agents", "bi\u{202e}di", &simple("d"));
    let latin = skill_dir(&f.home, ".agents", "latin");
    std::fs::create_dir_all(&latin).unwrap();
    std::fs::write(latin.join("SKILL.md"), b"---\ndescription: \xff\n---\nx").unwrap();
    let c = f.load();
    let ids: Vec<&str> = c.skills().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["windows"]);
    let read = c.skill("windows").unwrap();
    assert_eq!(
        (read.description(), read.body.as_str()),
        ("abc", "one\ntwo")
    );
    assert_eq!(c.warnings.len(), 2, "{:?}", c.warnings);
    for why in ["не в кодировке UTF-8", "имя нельзя набрать"] {
        assert!(
            c.warnings.iter().any(|w| w.contains(why)),
            "{:?}",
            c.warnings
        );
    }
    assert!(c.warnings.iter().all(|w| !w.contains('\u{202e}')));
}

#[test]
fn a_name_taken_by_the_project_is_told_at_the_start() {
    let f = Fixture::new();
    // Between `.workmate` levels it is as usual.
    skill(&f.home, ".workmate", "plain", &simple("d"));
    skill(&f.project, ".workmate", "plain", &simple("d"));
    assert!(f.load().warnings.is_empty());
    skill(&f.home, ".agents", "b", &simple("d"));
    skill(&f.home, ".workmate", "a", &simple("d"));
    skill(&f.project, ".agents", "a", &simple("d"));
    skill(&f.project, ".claude", "b", &simple("d"));
    let c = f.load();
    let told = "навыки: вместо ваших действуют навыки проекта с теми же именами: /a, /b";
    assert_eq!(c.warnings, [told]);
}

#[test]
fn many_skills_stay_short_on_the_screen() {
    let f = Fixture::new();
    skill(&f.home, ".agents", "a", &simple(&"я".repeat(150)));
    skill(&f.home, ".agents", "b", &simple("d"));
    skill(&f.project, ".claude", "c", &simple("d"));
    let c = f.load();
    let help = help_lines(&c).join("\n");
    let cut = format!(") {}…\n", "я".repeat(70));
    assert!(help.contains(&cut), "{help}");
    let status = status_lines(&c, &[]).join("\n");
    let counted = "Навыки Agent Skills: пользователь, .agents: 2; проект, .claude: 1";
    assert!(status.contains(counted), "{status}");
}

/// Only reading, only inside a loaded open skill of the user, after following links; secrets
/// and `deny` rules stay.
#[test]
fn the_files_of_a_user_skill_are_read_without_a_question() {
    let f = Fixture::new();
    skill(&f.home, ".agents", "a", &simple("d"));
    let dir = skill_dir(&f.home, ".agents", "a");
    let notes = dir.join("ref/notes.md");
    write(&notes, "notes");
    write(&dir.join(".env"), "X=1");
    write(&dir.join("private.md"), "private");
    skill(&f.home, ".agents", "skipped", "no description");
    skill(&f.home, ".agents", "lost", &simple("d"));
    skill(&f.home, ".workmate", "lost", &simple("d"));
    let other = f.home.join("other.txt");
    write(&other, "other");
    #[cfg(unix)]
    let link = {
        let link = dir.join("out.txt");
        std::os::unix::fs::symlink(&other, &link).unwrap();
        link
    };
    #[cfg(not(unix))]
    let link = other.clone();
    let closed = [
        skill_dir(&f.home, ".agents", "skipped").join("SKILL.md"),
        skill_dir(&f.home, ".agents", "lost").join("SKILL.md"),
        dir.join("../../../other.txt"),
        other,
        link,
    ];
    let c = f.load();
    let rules = PermissionRules {
        deny: vec!["read_file(*private.md)".into()],
        ..PermissionRules::default()
    };
    for mode in PermissionMode::ALL {
        let policy = PermissionPolicy::new(mode, &rules, &f.project, Vec::new())
            .unwrap()
            .with_skill_dirs(&c.user_skill_dirs());
        let decide = |tool: &str, risk, access: PathAccess| {
            policy.decide(tool, risk, "", &[access], &f.project)
        };
        let read = |path: &Path| {
            let access = PathAccess::Read(path.to_path_buf());
            decide("read_file", Risk::ReadOnly, access)
        };
        assert_eq!(read(&notes), PolicyDecision::Allow, "{mode:?}");
        for path in [dir.join(".env"), dir.join("private.md")] {
            let denied = matches!(read(&path), PolicyDecision::Deny { .. });
            assert!(denied, "{mode:?} {path:?}");
        }
        for path in &closed {
            assert_ne!(read(path), PolicyDecision::Allow, "{mode:?} {path:?}");
        }
        let change = PathAccess::Write(notes.clone());
        let written = decide("edit_file", Risk::Edit, change);
        assert_ne!(written, PolicyDecision::Allow, "{mode:?}");
    }
}
