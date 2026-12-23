use std::path::PathBuf;

use naparnik_api::ClientTool;
use serde_json::json;

use super::*;
use crate::config::{PermissionMode, ReplyLanguage};

fn size(chars: usize, tokens: u64) -> Size {
    Size { chars, tokens }
}

fn within(value: u64, target: u64, percent: u64) -> bool {
    value * 100 >= target * (100 - percent) && value * 100 <= target * (100 + percent)
}

/// `text` repeated and cut to exactly `chars` characters.
fn cut_to(text: &str, chars: usize) -> String {
    text.chars().cycle().take(chars).collect()
}

#[test]
fn estimator_table() {
    for (text, tokens) in [
        ("", 0),
        ("a", 1),
        ("abcd", 1),
        ("hello world", 3),
        ("fn main() {}", 3),
        ("привет", 3),
        ("привет, мир", 5),
        // 220 Cyrillic letters: one token per 2.2.
        (&"я".repeat(220), 100),
        // 390 ASCII characters: one token per 3.9.
        (&"x".repeat(390), 100),
    ] {
        assert_eq!(estimate_tokens(text), tokens, "{text:?}");
    }
    // Separators outside strings count twice; inside a string they do not.
    assert_eq!(estimate_tokens(r#"{"a":1,"b":2}"#), 3);
    assert_eq!(estimate_json_tokens(r#"{"a":1,"b":2}"#), 4);
    assert_eq!(estimate_json_tokens(r#"{"a":",,,,:::"}"#), weigh(16, 0));
    assert_eq!(estimate_json_tokens(r#"{"a":"x\",y"}"#), weigh(14, 0));
    assert_eq!(estimate_json_tokens(""), 0);
}

/// The measurements of 18.12.2026: the English preamble, 1749 characters = 444 tokens; eight
/// tool definitions, 5135 characters of JSON = 1311 tokens.
#[test]
fn estimator_matches_the_calibration_within_15_percent() {
    let prose = "Read project files yourself with the tools. Do not ask the user to send files, \
                 their contents or command output: get them yourself. Read a file before you \
                 change it. Make targeted edits; rewrite a whole file only if it is new or small. \
                 Finish the task; do not stop at a plan. After changes, check the result by \
                 running it: the build, the tests, the program itself. ";
    let prose = cut_to(prose, 1749);
    assert_eq!(prose.chars().count(), 1749);
    let tokens = estimate_tokens(&prose);
    assert!(within(tokens, 444, 15), "{tokens}");

    let tool = |name: &str| {
        json!({
            "name": name,
            "description": "Reads a text file of the project and returns its lines with \
                            numbers. Use offset and limit for large files; binary files are \
                            refused. Paths are relative to the project root.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "File path, relative to the project root."},
                    "offset": {"type": "integer", "description": "First line to read, from 1."},
                    "limit": {"type": "integer", "description": "How many lines to read."}
                },
                "required": ["path"],
                "additionalProperties": false
            }
        })
    };
    let tools: Vec<_> = (0..12).map(|i| tool(&format!("tool_{i}"))).collect();
    let compact = serde_json::to_string(&tools).unwrap();
    // The measurement wrote JSON with ", " and ": " (Python's json.dumps).
    let spaced = compact.replace("\",\"", "\", \"").replace("\":", "\": ");
    let spaced = spaced.replace("},{", "}, {").replace("],\"", "], \"");
    let json_text = cut_to(&spaced, 5135);
    let tokens = estimate_tokens(&json_text);
    assert!(within(tokens, 1311, 15), "{tokens}");
    // The compact form as the program sends it gives about the same.
    let spaced_chars = u64::try_from(spaced.chars().count()).unwrap();
    let target = 1311 * spaced_chars / 5135;
    let tokens = estimate_json_tokens(&compact);
    assert!(within(tokens, target, 15), "{tokens} vs {target}");
}

#[test]
fn russian_prose_costs_one_token_per_two_to_two_and_a_half_letters() {
    let text = "Прочитай файл перед изменением и проверь результат запуском тестов. ".repeat(10);
    let letters = u64::try_from(text.chars().filter(|c| c.is_alphabetic()).count()).unwrap();
    let tokens = estimate_tokens(&text);
    assert!(
        tokens * 26 >= letters * 10 && tokens * 19 <= letters * 10,
        "{tokens} for {letters}"
    );
}

fn parts() -> PreambleParts {
    PreambleParts {
        base: size(1749, 444),
        onec: Some(size(480, 150)),
        instructions: Some(size(1200, 400)),
        workmate: Some(size(320, 90)),
    }
}

fn files() -> Vec<FileSize> {
    vec![
        FileSize {
            path: PathBuf::from("/p/AGENTS.md"),
            level: Level::Project,
            size: size(800, 250),
            cut: false,
        },
        FileSize {
            path: PathBuf::from("/home/u/.workmate/WORKMATE.md"),
            level: Level::User,
            size: size(32000, 14545),
            cut: true,
        },
    ]
}

fn tool(name: &str, chars: usize, tokens: u64) -> ToolSize {
    ToolSize {
        name: name.to_owned(),
        size: size(chars, tokens),
    }
}

fn tools() -> Vec<ToolSize> {
    vec![
        tool("read_file", 1200, 300),
        tool("run_command", 2000, 520),
        tool("edit_file", 1935, 491),
    ]
}

const USAGE: LastUsage = LastUsage {
    prompt_tokens: 12000,
    cached_tokens: 11264,
    max_context: 384_000,
};

const SUMMARY: &str = "Контекст разговора:
  служебная часть сервера Напарника  ~5300 ток. (оценка, замер 18.12.2026)
  преамбула программы                ~444 ток. (1749 симв.)
  раздел 1С                          ~150 ток. (480 симв.)
  инструкции проекта, файлов: 2      ~400 ток. (1200 симв.)
  навыки и команды .workmate         ~90 ток. (320 симв.)
  описания инструментов: 3           ~1311 ток. (5135 симв.)
  история разговора (разница)        ~4305 ток.
  итого по ответу сервера            12000 ток., из кэша 11264; 3.1 % окна 384000
\"~\" - оценка программы по числу символов; без \"~\" - из ответа сервера.";

#[test]
fn report_with_a_last_usage() {
    assert_eq!(
        render(&parts(), &files(), &tools(), Some(USAGE), false),
        SUMMARY
    );
}

#[test]
fn report_all_lists_tools_and_files_by_size() {
    let all = render(&parts(), &files(), &tools(), Some(USAGE), true);
    let expected = format!(
        "{SUMMARY}

Инструменты, по размеру:
  run_command                        ~520 ток. (2000 симв.)
  edit_file                          ~491 ток. (1935 симв.)
  read_file                          ~300 ток. (1200 симв.)

Файлы инструкций, по размеру:
  /home/u/.workmate/WORKMATE.md (пользователь) ~14545 ток. (32000 симв.), обрезан
  /p/AGENTS.md (проект)              ~250 ток. (800 симв.)"
    );
    assert_eq!(all, expected);
}

#[test]
fn report_before_the_first_answer_has_only_estimates() {
    let parts = PreambleParts {
        base: size(1749, 444),
        ..PreambleParts::default()
    };
    let out = render(&parts, &[], &[tool("read_file", 1200, 300)], None, false);
    assert_eq!(
        out,
        "Контекст разговора:
  служебная часть сервера Напарника  ~5300 ток. (оценка, замер 18.12.2026)
  преамбула программы                ~444 ток. (1749 симв.)
  описания инструментов: 1           ~300 ток. (1200 симв.)
  история разговора (разница)        ответа сервера в этом контексте ещё не было
  итого (оценка)                     ~6044 ток.; ~1.6 % окна 384000
\"~\" - оценка программы по числу символов; без \"~\" - из ответа сервера."
    );
    // `all` without files and tools.
    let out = render(&parts, &[], &[], None, true);
    assert!(
        out.ends_with("Инструменты, по размеру: нет\n\nФайлы инструкций, по размеру: нет"),
        "{out}"
    );
}

#[test]
fn history_is_never_negative_and_the_legend_says_the_parts_are_estimates() {
    let parts = PreambleParts {
        base: size(1749, 444),
        ..PreambleParts::default()
    };
    // The mock server's usage: smaller than the server's own part alone.
    let usage = LastUsage {
        prompt_tokens: 1200,
        cached_tokens: 1024,
        max_context: 0,
    };
    let out = render(
        &parts,
        &[],
        &[tool("read_file", 1200, 300)],
        Some(usage),
        false,
    );
    assert!(
        out.contains("  история разговора (разница)        ~0 ток.\n"),
        "{out}"
    );
    assert!(!out.contains("~-"), "{out}");
    assert!(
        out.contains("1200 ток., из кэша 1024; 0.3 % окна 384000"),
        "{out}"
    );
    assert!(
        out.ends_with(
            "Сумма оценок частей больше итога сервера: части оценены грубо, история показана как 0."
        ),
        "{out}"
    );
    // Exactly at the sum: 0 and no excuse.
    let usage = LastUsage {
        prompt_tokens: 5300 + 444 + 300,
        ..usage
    };
    let out = render(
        &parts,
        &[],
        &[tool("read_file", 1200, 300)],
        Some(usage),
        false,
    );
    assert!(out.contains("~0 ток.\n"), "{out}");
    assert!(!out.contains("Сумма оценок"), "{out}");
}

#[test]
fn lists_are_capped_at_40_lines() {
    let many: Vec<ToolSize> = (0..45)
        .map(|i| tool(&format!("t{i:02}"), 100 + i, 30))
        .collect();
    let out = render(&PreambleParts::default(), &[], &many, None, true);
    let list: Vec<&str> = out
        .split("Инструменты, по размеру:\n")
        .nth(1)
        .unwrap()
        .split("\n\n")
        .next()
        .unwrap()
        .lines()
        .collect();
    assert_eq!(list.len(), 41, "{out}");
    assert!(list[0].starts_with("  t44 "), "{out}");
    assert!(list[39].starts_with("  t05 "), "{out}");
    assert_eq!(list[40], "  … и ещё 5");
}

#[test]
fn shares_of_the_window() {
    assert_eq!(share(1200, 384_000), "0.3");
    assert_eq!(share(38_400, 384_000), "10");
    assert_eq!(share(12_000, 384_000), "3.1");
    assert_eq!(share(5, 0), "500");
}

fn facts() -> PreambleFacts {
    PreambleFacts {
        os: "Linux x86_64".into(),
        shell: "sh (POSIX)".into(),
        cwd: PathBuf::from("/work/proj"),
        project_root: PathBuf::from("/work/proj"),
        date: "2026-12-18".into(),
        mode: PermissionMode::Ask,
        confirmations: crate::permissions::Confirmations::Normal,
        tools: vec!["read_file".into(), "edit_file".into()],
        plan_tool: false,
        onec_roots: Vec::new(),
        sandbox: None,
        checks: false,
        reply_language: ReplyLanguage::Auto,
        workmate: Some("Skills:\n- review: code review".into()),
    }
}

fn file(path: &str, text: &str, kind: InstructionKind) -> InstructionFile {
    InstructionFile {
        path: PathBuf::from(path),
        text: text.to_owned(),
        kind,
    }
}

#[tokio::test]
async fn sources_measure_the_parts_of_the_preamble_that_is_sent() {
    let files = vec![
        file(
            "/home/u/.workmate/WORKMATE.md",
            "Отвечай кратко.",
            InstructionKind::Workmate(Level::User),
        ),
        file(
            "/work/proj/AGENTS.md",
            "Run the tests.",
            InstructionKind::Agents,
        ),
    ];
    let sources = ContextSources::new(&facts(), &files, ToolRegistry::new());
    let p = sources.preamble;
    assert_eq!(p.onec, None);
    assert_eq!(
        p.workmate,
        Some(Size::of("\nSkills:\n- review: code review\n"))
    );
    // The parts add up to the whole preamble, but for the "no instruction files" line the base
    // has in place of the files.
    let whole = preamble::build_preamble(&facts(), &files).chars().count();
    let parts = p.base.chars + p.instructions.unwrap().chars + p.workmate.unwrap().chars;
    let placeholder = crate::model_text::PREAMBLE_NO_INSTRUCTIONS.chars().count();
    assert_eq!(parts, whole + placeholder);
    assert_eq!(
        sources.files,
        [
            FileSize {
                path: PathBuf::from("/home/u/.workmate/WORKMATE.md"),
                level: Level::User,
                size: Size::of("Отвечай кратко."),
                cut: false,
            },
            FileSize {
                path: PathBuf::from("/work/proj/AGENTS.md"),
                level: Level::Project,
                size: Size::of("Run the tests."),
                cut: false,
            }
        ]
    );
    // No files: no instructions line; no tools offered.
    let sources = ContextSources::new(&facts(), &[], ToolRegistry::new());
    assert_eq!(sources.preamble.instructions, None);
    let out = sources.report(None, false).await;
    assert!(!out.contains("инструкции проекта"), "{out}");
    assert!(out.contains("  описания инструментов: 0 "), "{out}");
}

#[test]
fn files_over_the_cap_are_cut_and_marked() {
    let max = preamble::INSTRUCTIONS_MAX_CHARS;
    let files = [
        file(
            "/a/AGENTS.md",
            &"a".repeat(max - 10),
            InstructionKind::Agents,
        ),
        file(
            "/a/.workmate/WORKMATE.md",
            &"б".repeat(25),
            InstructionKind::Workmate(Level::Project),
        ),
        file(
            "/u/.workmate/WORKMATE.md",
            "late",
            InstructionKind::Workmate(Level::User),
        ),
    ];
    let sizes = file_sizes(&files);
    assert_eq!(sizes[0].size.chars, max - 10);
    assert!(!sizes[0].cut);
    assert_eq!(sizes[1].size, Size::of(&"б".repeat(10)));
    assert!(sizes[1].cut);
    assert_eq!(sizes[2].size, Size::default());
    assert!(sizes[2].cut);
    assert_eq!(sizes[2].level, Level::User);
}

#[test]
fn tool_sizes_are_those_of_the_json_definitions() {
    let tool = ClientTool {
        name: "read_file".into(),
        description: "Reads a file.".into(),
        parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
    };
    let json = serde_json::to_string(&tool).unwrap();
    assert_eq!(
        tool_sizes(&[tool]),
        [ToolSize {
            name: "read_file".into(),
            size: Size {
                chars: json.chars().count(),
                tokens: estimate_json_tokens(&json),
            },
        }]
    );
}

#[test]
fn the_last_usage_follows_the_events_and_is_forgotten_with_a_new_context() {
    let usage = |prompt| Event::Usage {
        prompt_tokens: prompt,
        cached_tokens: 7,
        completion_tokens: 3,
        context_tokens: prompt + 3,
        max_context: 384_000,
    };
    let mut slot = None;
    LastUsage::track(&mut slot, &usage(100));
    LastUsage::track(&mut slot, &Event::TurnStarted);
    LastUsage::track(&mut slot, &usage(250));
    assert_eq!(
        slot,
        Some(LastUsage {
            prompt_tokens: 250,
            cached_tokens: 7,
            max_context: 384_000,
        })
    );
    for reset in [
        Event::Compacted {
            status: "ok".into(),
        },
        Event::ConversationStarted {
            conversation_uuid: "c".into(),
        },
        Event::SessionStarted {
            session_id: "s".into(),
            conversation_uuid: None,
            cwd: PathBuf::from("/"),
        },
    ] {
        LastUsage::track(&mut slot, &usage(1));
        LastUsage::track(&mut slot, &reset);
        assert_eq!(slot, None, "{reset:?}");
    }
}

#[test]
fn usage_event_of_an_answer() {
    let usage = naparnik_api::Usage {
        prompt_tokens: Some(1200),
        cached_tokens: Some(1024),
        completion_tokens: Some(30),
        reasoning_tokens: None,
        total_tokens: Some(1230),
    };
    assert_eq!(
        Event::usage(&usage, Some(384_000)),
        Event::Usage {
            prompt_tokens: 1200,
            cached_tokens: 1024,
            completion_tokens: 30,
            context_tokens: 1230,
            max_context: 384_000,
        }
    );
    assert_eq!(
        Event::usage(&naparnik_api::Usage::default(), None),
        Event::Usage {
            prompt_tokens: 0,
            cached_tokens: 0,
            completion_tokens: 0,
            context_tokens: 0,
            max_context: 0,
        }
    );
}
