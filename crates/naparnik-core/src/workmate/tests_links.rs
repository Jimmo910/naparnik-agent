//! Where the files of the `.workmate` levels and the rule files may lead: a file of the project
//! whose real path is outside the project root, or any file whose real path is a secret, is
//! skipped with one warning. Unix only (symbolic links).
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use super::tests::{Fixture, write};
use super::*;
use crate::preamble::{InstructionFiles, InstructionSources, collect_instruction_files};
use crate::sandbox::policy::protected_with_home_secrets;

const OUTSIDE: &str = "ссылка ведёт за пределы проекта";
const SECRET: &str = "файл с секретами";

fn outside(f: &Fixture) -> PathBuf {
    f.home.parent().unwrap().join("outside")
}

fn link(target: &Path, link: &Path) {
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    symlink(target, link).unwrap();
}

fn rules(f: &Fixture) -> InstructionFiles {
    collect_instruction_files(&InstructionSources {
        project_root: &f.project,
        cwd: &f.project,
        user_config_dir: &f.home.join("config"),
        workmate: Some(&f.locations(true)),
        protected: &[],
    })
}

fn texts(found: &InstructionFiles) -> Vec<&str> {
    found.files.iter().map(|f| f.text.as_str()).collect()
}

fn count(warnings: &[String], needle: &str) -> usize {
    warnings.iter().filter(|w| w.contains(needle)).count()
}

fn command_names(c: &Catalog) -> Vec<&str> {
    c.commands().map(|c| c.name.as_str()).collect()
}

fn skill_ids(c: &Catalog) -> Vec<&str> {
    c.skills().map(|s| s.id.as_str()).collect()
}

#[test]
fn project_links_out_of_the_project_are_refused() {
    let f = Fixture::new();
    let out = outside(&f);
    write(&out.join("rules.md"), "чужие правила");
    write(&out.join("notes.txt"), "чужой файл");
    write(
        &out.join("tool.json"),
        r#"{"name": "Read", "arguments": {}}"#,
    );
    let project = f.dir(Level::Project);
    link(&out.join("rules.md"), &f.project.join("AGENTS.md"));
    link(&out.join("notes.txt"), &project.join(RULES_FILE));
    link(&out.join("rules.md"), &project.join("commands/c.md"));
    write(&project.join("skills/s/SKILL.md"), "навык !tool('read')");
    link(
        &out.join("tool.json"),
        &project.join("skills/s/tools/read.json"),
    );

    let found = rules(&f);
    assert!(found.files.is_empty(), "{:?}", texts(&found));
    assert_eq!(count(&found.warnings, OUTSIDE), 2, "{:#?}", found.warnings);

    let c = f.load();
    assert!(command_names(&c).is_empty());
    assert_eq!(skill_ids(&c), ["s"]);
    assert!(c.skill("s").unwrap().tools.is_empty());
    assert_eq!(count(&c.warnings, OUTSIDE), 2, "{:#?}", c.warnings);
    assert_eq!(c.warnings.len(), 2, "{:#?}", c.warnings);
}

#[test]
fn links_to_secrets_are_refused_at_every_level() {
    let f = Fixture::new();
    let out = outside(&f);
    write(&f.project.join(".env"), "TOKEN=1");
    write(&out.join("id_ed25519"), "ключ");
    write(&out.join("u.md"), "команда пользователя");
    let project = f.dir(Level::Project);
    let user = f.dir(Level::User);
    // Inside the project, but a secret.
    link(&f.project.join(".env"), &f.project.join("AGENTS.md"));
    link(&f.project.join(".env"), &project.join("commands/env.md"));
    link(&f.project.join(".env"), &project.join("skills/k/SKILL.md"));
    // The user level may link out of it, but not to a secret.
    link(&out.join("id_ed25519"), &user.join(RULES_FILE));
    link(&out.join("u.md"), &user.join("commands/u.md"));

    let found = rules(&f);
    assert!(found.files.is_empty(), "{:?}", texts(&found));
    assert_eq!(count(&found.warnings, SECRET), 2, "{:#?}", found.warnings);

    let c = f.load();
    assert_eq!(command_names(&c), ["u"]);
    assert!(skill_ids(&c).is_empty());
    assert_eq!(count(&c.warnings, SECRET), 2, "{:#?}", c.warnings);
    assert_eq!(
        c.expand(&super::tests::invoke("u", "")).unwrap().text(),
        "команда пользователя"
    );
}

#[test]
fn links_inside_the_project_to_ordinary_files_are_used() {
    let f = Fixture::new();
    write(&f.project.join("docs/rules.md"), "правила из docs");
    write(&f.project.join("docs/ok.md"), "команда из docs");
    write(&f.project.join("shared/skill/SKILL.md"), "общий навык");
    let project = f.dir(Level::Project);
    link(
        &f.project.join("docs/rules.md"),
        &f.project.join("AGENTS.md"),
    );
    link(
        &f.project.join("docs/ok.md"),
        &project.join("commands/ok.md"),
    );
    link(&f.project.join("shared/skill"), &project.join("skills/s2"));

    let found = rules(&f);
    assert_eq!(texts(&found), ["правила из docs"]);
    assert!(found.warnings.is_empty(), "{:#?}", found.warnings);
    let c = f.load();
    assert_eq!(command_names(&c), ["ok"]);
    assert_eq!(skill_ids(&c), ["s2"]);
    assert!(c.warnings.is_empty(), "{:#?}", c.warnings);
}

#[test]
fn a_symlinked_project_workmate_directory_is_refused_whole() {
    let f = Fixture::new();
    let wm = outside(&f).join("wm");
    write(&wm.join(RULES_FILE), "чужие правила");
    write(&wm.join("commands/x.md"), "чужая команда");
    write(&wm.join("skills/y/SKILL.md"), "чужой навык");
    link(&wm, &f.dir(Level::Project));

    let found = rules(&f);
    assert!(found.files.is_empty(), "{:?}", texts(&found));
    assert_eq!(count(&found.warnings, OUTSIDE), 1, "{:#?}", found.warnings);
    let c = f.load();
    assert!(command_names(&c).is_empty() && skill_ids(&c).is_empty());
    // One warning for the directory, not one per file in it.
    assert_eq!(c.warnings.len(), 1, "{:#?}", c.warnings);
    assert!(c.warnings[0].contains(OUTSIDE), "{:#?}", c.warnings);
}

#[test]
fn a_symlinked_skill_directory_out_of_the_project_is_refused() {
    let f = Fixture::new();
    let skill = outside(&f).join("skill");
    write(&skill.join("SKILL.md"), "навык снаружи");
    link(&skill, &f.dir(Level::Project).join("skills/z"));
    // The same link at the user level is the user's own.
    link(&skill, &f.dir(Level::User).join("skills/zz"));

    let c = f.load();
    assert_eq!(skill_ids(&c), ["zz"]);
    assert_eq!(c.warnings.len(), 1, "{:#?}", c.warnings);
    assert!(c.warnings[0].contains(OUTSIDE), "{:#?}", c.warnings);
}

/// The user's rules linked into a home secret of the sandbox list are not read either.
#[test]
fn a_link_into_a_home_secret_is_refused() {
    let f = Fixture::new();
    let secret = f.home.join(".claude/CLAUDE.md");
    write(&secret, "private notes");
    link(&secret, &f.dir(Level::User).join(RULES_FILE));
    let protected = protected_with_home_secrets(&[], Some(&f.home));
    let found = collect_instruction_files(&InstructionSources {
        project_root: &f.project,
        cwd: &f.project,
        user_config_dir: &f.home.join("config"),
        workmate: Some(&f.locations(false)),
        protected: &protected,
    });
    assert!(found.files.is_empty(), "{:?}", texts(&found));
    assert_eq!(count(&found.warnings, SECRET), 1, "{:#?}", found.warnings);
}
