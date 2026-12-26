//! Tests of the edge cases of the `.workmate` support: long lines, values that look like tool
//! calls, bad parameters, decomposed names, size limits.

use std::collections::BTreeMap;

use serde_json::json;

use super::files::MAX_FILE_BYTES;
use super::tests::{Fixture, invoke, write};
use super::*;
use crate::preamble::{InstructionSources, find_instruction_files};
use crate::slash::{self, Command};

/// A 900 KB one-line description is cut to [`LINE_MAX_CHARS`] in the preamble (also for the
/// first entry of the list), in `/help` and in the transcript line.
#[test]
fn long_lines_are_cut_everywhere_they_are_listed() {
    let f = Fixture::new();
    let long = "д".repeat(900 * 1024 / 2);
    write(
        &f.dir(Level::User).join("skills/big/SKILL.md"),
        &format!("---\ndescription: {long}\n---\nтело"),
    );
    write(
        &f.dir(Level::User).join("commands/cmd.md"),
        &format!("{long}\nвторая"),
    );
    let c = f.load();
    let section = c.preamble_section().unwrap();
    let cap = SKILLS_LIST_MAX_CHARS + model_text::SKILLS_HEADER.len() + 1000;
    assert!(section.chars().count() < cap, "{}", section.len());
    let entry = format!("- big: {}…", "д".repeat(LINE_MAX_CHARS));
    assert!(section.contains(&entry), "{section}");

    for line in help_lines(&c) {
        assert!(line.chars().count() < 3 * LINE_MAX_CHARS, "{}", line.len());
    }
    let command = c.expand(&invoke("cmd", "")).unwrap().first_line();
    assert_eq!(command.chars().count(), LINE_MAX_CHARS + 1);
    assert!(command.ends_with('…'));
    // The message itself is not cut.
    assert!(c.expand(&invoke("cmd", "")).unwrap().text().contains(&long));
    assert_eq!(clip("короткая"), "короткая");
}

/// The body is split at its own `!tool` calls first; a value that looks like a call stays
/// text, and the tool file's placeholders get the values as JSON strings.
#[test]
fn values_never_become_tool_calls() {
    let f = Fixture::new();
    let dir = f.dir(Level::User).join("skills/t");
    write(&dir.join("SKILL.md"), "Смотри ${see}; файл: !tool('read')");
    write(
        &dir.join("tools/read.json"),
        r#"{"name": "Read", "arguments": {"path": "${file}", "n": 1}}"#,
    );
    let c = f.load();
    let e = c
        .expand(&invoke(
            "t",
            "see=!tool('read');file=a\", \"x\": \"y -- дальше",
        ))
        .unwrap();
    let calls = e.tool_calls();
    assert_eq!(calls.len(), 1, "{:?}", e.parts);
    assert_eq!(
        calls[0].arguments,
        json!({"path": "a\", \"x\": \"y", "n": 1})
    );
    assert_eq!(
        e.render(&["<файл>".to_owned()]),
        "Смотри !tool('read'); файл: <файл>\n\nдальше"
    );
    // A missing value of the tool file is reported like one of the body.
    let err = c.expand(&invoke("t", "see=x -- дальше")).unwrap_err();
    assert_eq!(
        err,
        ExpandError::MissingVariables {
            skill: "t".into(),
            names: vec!["file".into()]
        }
    );
    // For the model the hint carries the filled arguments.
    let skill = c.skill("t").unwrap();
    let vars = BTreeMap::from([
        ("see".to_owned(), "!tool('read')".to_owned()),
        ("file".to_owned(), "b.bsl".to_owned()),
    ]);
    let text = c.expand_skill(skill, &vars, "", false).unwrap().text();
    assert!(
        text.starts_with("Смотри !tool('read'); файл: [call the tool read_file with the arguments"),
        "{text}"
    );
    assert!(text.contains("\"path\":\"b.bsl\""), "{text}");
}

#[test]
fn a_trailing_double_dash_stays_in_the_skill_message() {
    let (params, rest) = parse_params("x=one -- explain git diff --").unwrap();
    assert_eq!(params, BTreeMap::from([("x".to_owned(), "one".to_owned())]));
    assert_eq!(rest, "explain git diff --");
}

/// Text before ` -- ` that is not `key=value;...` is an error naming the piece; without
/// ` -- ` the old rule stays (all pieces valid: parameters, otherwise the whole text).
#[test]
fn bad_parameters_are_an_error() {
    assert_eq!(parse_params("foo -- текст"), Err("foo".to_owned()));
    assert_eq!(parse_params("a=1; b -- текст"), Err("b".to_owned()));
    assert_eq!(parse_params("a b=1 --"), Err("a b=1".to_owned()));
    assert_eq!(
        parse_params("a=1 -- текст"),
        Ok((
            BTreeMap::from([("a".to_owned(), "1".to_owned())]),
            "текст".to_owned()
        ))
    );
    assert_eq!(
        parse_params("сделай a=1 тут"),
        Ok((BTreeMap::new(), "сделай a=1 тут".to_owned()))
    );

    let f = Fixture::new();
    write(&f.dir(Level::User).join("skills/s/SKILL.md"), "тело");
    let c = f.load();
    let err = c.expand(&invoke("s", "строка -- текст")).unwrap_err();
    assert_eq!(
        err,
        ExpandError::BadParams {
            skill: "s".into(),
            piece: "строка".into()
        }
    );
    assert!(err.to_string().contains("\"строка\""), "{err}");
}

#[tokio::test]
async fn the_skill_tool_keeps_double_dashes_inside_parameter_values() {
    use crate::tool::{Tool, ToolContext, ToolOutcome};
    let f = Fixture::new();
    write(
        &f.dir(Level::User).join("skills/v/SKILL.md"),
        "${text} (line ${line})",
    );
    let tool = SkillTool::new(std::sync::Arc::new(f.load()));
    let ctx = ToolContext::new(f.project.clone(), f.project.clone());
    let args = json!({"id": "v", "params": "text=Fix login -- urgent;line=7"});
    let out = tool.run(args, &ctx).await;
    assert_eq!(out.status, ToolOutcome::Ok);
    assert_eq!(out.text, "Fix login -- urgent (line 7)");
}

/// The same for the model: a bad `params` string of the `skill` tool is an error, not ignored.
#[tokio::test]
async fn the_skill_tool_refuses_bad_params() {
    use crate::tool::{Tool, ToolContext, ToolOutcome};
    let f = Fixture::new();
    write(
        &f.dir(Level::User).join("skills/v/SKILL.md"),
        "строка ${line}",
    );
    let c = std::sync::Arc::new(f.load());
    let tool = SkillTool::new(c);
    let ctx = ToolContext::new(f.project.clone(), f.project.clone());
    let out = tool.run(json!({"id": "v", "params": "line"}), &ctx).await;
    assert_eq!(out.status, ToolOutcome::Error);
    assert!(out.text.contains("\"line\""), "{}", out.text);
}

/// A file name stored decomposed (NFD) is found by the name typed composed (NFC), and the
/// other way round. Built-in names stay case-sensitive, and a file shadowed by one is not
/// callable in another case either.
#[test]
fn names_compare_in_nfc() {
    let nfd = "\u{438}\u{306}\u{43e}\u{434}"; // "йод": и + combining breve
    let nfc = "\u{439}\u{43e}\u{434}";
    assert_ne!(nfd, nfc);
    assert_eq!(crate::names::nfc(nfd), nfc);
    let f = Fixture::new();
    let user = f.dir(Level::User);
    write(
        &user.join(format!("commands/{nfd}.md")),
        "команда {{ARGUMENTS}}",
    );
    write(&user.join(format!("skills/{nfc}2/SKILL.md")), "навык");
    write(&user.join("commands/Status.md"), "не вызывается");
    let c = f.load();
    assert!(c.knows(nfc) && c.knows(nfd));
    assert!(c.knows(&format!("{nfd}2")));
    let cmd = slash::parse_with(&format!("/{nfc} x"), &c).unwrap();
    let Command::Workmate(call) = cmd else {
        unreachable!()
    };
    assert_eq!(c.expand(&call).unwrap().text(), "команда x");
    // `/Status` is not a built-in (they are case-sensitive) and not the shadowed file.
    assert!(!c.knows("Status"));
    assert!(matches!(
        slash::parse_with("/Status", &c),
        Some(Command::Unknown(_))
    ));
}

/// Commands, skills and tool files over [`MAX_FILE_BYTES`] are skipped with a warning, a
/// file of exactly that size is used; a rule file is read up to that size.
#[test]
fn files_over_the_size_limit() {
    let f = Fixture::new();
    let user = f.dir(Level::User);
    let max = usize::try_from(MAX_FILE_BYTES).unwrap();
    let big = "a".repeat(max + 1);
    let exact = "b".repeat(max);
    write(&user.join("commands/big.md"), &big);
    write(&user.join("commands/exact.md"), &exact);
    write(&user.join("skills/big/SKILL.md"), &big);
    write(&user.join("skills/tooled/SKILL.md"), "x !tool('t')");
    write(&user.join("skills/tooled/tools/t.json"), &big);
    write(&user.join(RULES_FILE), &format!("{big}tail"));
    let c = f.load();
    let names: Vec<&str> = c.commands().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["exact"]);
    let ids: Vec<&str> = c.skills().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["tooled"]);
    assert!(c.skill("tooled").unwrap().tools.is_empty());
    let too_big = c
        .warnings
        .iter()
        .filter(|w| w.contains("файл больше"))
        .count();
    assert_eq!(too_big, 3, "{:#?}", c.warnings);
    assert!(c.warnings.iter().all(|w| w.contains("1048576")));

    let files = find_instruction_files(&InstructionSources {
        project_root: &f.project,
        cwd: &f.project,
        user_config_dir: &f.home.join("config"),
        workmate: Some(&f.locations(false)),
        protected: &[],
    });
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].text.len(), max);
    assert!(!files[0].text.contains("tail"));
}
