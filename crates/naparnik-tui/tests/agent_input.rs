//! Agent requests are ordinary turns in the TUI.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::PermissionMode;
use naparnik_core::loops::{LoopLimits, LoopPace};
use naparnik_core::protocol::{Event, Op};
use naparnik_core::queue::MessageQueue;
use naparnik_core::workmate::{Catalog, LoadOptions, Locations};
use naparnik_tui::host::{HostReply, HostRequest};
use naparnik_tui::{App, AppEffect, AppInput, AppOptions};

const REQUEST: &str = "Запусти агента, который найдёт файл регистрации";

fn app() -> App {
    App::new(AppOptions {
        width: 120,
        height: 20,
        no_color: true,
        mode: PermissionMode::Ask,
        trusted: true,
    })
}

fn press(app: &mut App, code: KeyCode, at: Instant) -> Vec<AppEffect> {
    app.handle(AppInput::Key(KeyEvent::new(code, KeyModifiers::NONE), at))
}

fn submit(app: &mut App, text: &str, at: Instant) -> Vec<AppEffect> {
    let gap = Duration::from_millis(60);
    let mut key_at = at - gap * text.chars().count() as u32;
    for ch in text.chars() {
        press(app, KeyCode::Char(ch), key_at);
        key_at += gap;
    }
    press(app, KeyCode::Enter, at)
}

fn no_input(effects: &[AppEffect]) {
    assert!(parent_text(effects).is_empty());
}

fn parent_text(effects: &[AppEffect]) -> Vec<&str> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            AppEffect::SendOp(Op::UserInput { text }) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn plan_only_quote_negation_and_normal_input_do_not_launch_or_duplicate() {
    let at = Instant::now();
    let quoted = format!("\u{ab}{REQUEST}\u{bb}");
    let negated = format!("Не запускай: {REQUEST}");
    for ordinary in ["Только составь план", &quoted, &negated, "Обычный вопрос"]
    {
        let mut editor = app();
        let effects = submit(&mut editor, ordinary, at);

        assert_eq!(parent_text(&effects), [ordinary]);
    }
    let mut programmatic = app();
    programmatic.input.set_text(REQUEST);
    assert_eq!(
        parent_text(&press(&mut programmatic, KeyCode::Enter, at)),
        [REQUEST]
    );
}

#[test]
fn only_the_loop_task_sends_input_on_replay() {
    let at = Instant::now();
    let mut replay = app();
    replay.set_adaptive_screen(true);
    replay.append_transcript_text(REQUEST);
    no_input(&replay.handle(AppInput::Engine(Event::TurnStarted)));
    no_input(&replay.handle(AppInput::Engine(Event::TextDelta {
        text: REQUEST.to_owned(),
    })));
    no_input(&replay.handle(AppInput::Host(HostReply::Text(REQUEST.to_owned()))));
    assert!(replay.input.is_empty());

    let mut scheduled = app();
    scheduled.set_loops(LoopLimits::default(), 97, LoopPace::new());
    scheduled.handle(AppInput::Tick(at - Duration::from_secs(5)));
    let effects = submit(&mut scheduled, &format!("/loop 1m {REQUEST}"), at);

    assert_eq!(parent_text(&effects), [REQUEST]);
}

/// The command `/fixture-bytes` and the skill `/fixture-tool`, which runs a tool, in `dir`.
fn catalog(dir: &std::path::Path) -> std::io::Result<Arc<Catalog>> {
    let commands = dir.join(".workmate/commands");
    let skill = dir.join(".workmate/skills/fixture-tool");
    std::fs::create_dir_all(&commands)?;
    std::fs::create_dir_all(skill.join("tools"))?;
    std::fs::write(commands.join("fixture-bytes.md"), REQUEST)?;
    std::fs::write(skill.join("SKILL.md"), "!tool('read')")?;
    std::fs::write(
        skill.join("tools/read.json"),
        r#"{"name":"Read","arguments":{"path":"fixture.txt"}}"#,
    )?;
    let catalog = Catalog::load(
        &Locations {
            project: dir.to_owned(),
            ..Locations::default()
        },
        LoadOptions {
            enabled: true,
            project_trusted: true,
            tools: vec!["read_file".to_owned()],
            cwd: dir.to_owned(),
            ..LoadOptions::default()
        },
    );
    Ok(Arc::new(catalog))
}

/// The host ran the tools of the skill `id`.
fn skill_results(app: &mut App, id: u64) -> Vec<AppEffect> {
    app.handle(AppInput::Host(HostReply::SkillResults {
        id,
        results: vec![REQUEST.to_owned()],
        warnings: Vec::new(),
    }))
}

/// What is typed while the tools of a skill run waits for its turn; Esc gives the skill up, and what its
/// tools say later is for nobody, also when it is called again.
#[test]
fn a_skill_whose_tools_run_is_waited_for_or_given_up() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let at = Instant::now();
    let mut editor = app();
    editor.set_workmate(catalog(dir.path())?);
    submit(&mut editor, "/fixture-tool", at);
    no_input(&submit(
        &mut editor,
        "and then",
        at + Duration::from_secs(2),
    ));
    let sent = skill_results(&mut editor, 1);
    assert!(matches!(parent_text(&sent).as_slice(), [only] if only.contains(REQUEST)));
    editor.handle(AppInput::Engine(Event::TurnStarted));
    let end = editor.handle(AppInput::Engine(Event::TurnCompleted {
        last_message_uuid: None,
        denied_calls: 0,
        executed_calls: 0,
        stopped_by_user: false,
    }));
    assert_eq!(parent_text(&end), ["and then"]);

    let mut editor = app();
    editor.set_workmate(catalog(dir.path())?);
    submit(&mut editor, "/fixture-tool", at);
    let stopped = press(&mut editor, KeyCode::Esc, at + Duration::from_secs(2));
    assert!(stopped.contains(&AppEffect::Host(HostRequest::PromptStop)));
    no_input(&skill_results(&mut editor, 1));
    submit(&mut editor, "/fixture-tool", at + Duration::from_secs(4));
    no_input(&skill_results(&mut editor, 1));
    assert_eq!(parent_text(&skill_results(&mut editor, 2)).len(), 1);
    Ok(())
}

#[test]
fn workmate_file_and_skill_tool_same_bytes_stay_ordinary_turn_data() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut editor = app();
    editor.set_workmate(catalog(dir.path())?);
    let at = Instant::now();
    let file = submit(&mut editor, "/fixture-bytes", at);

    // The typed line names the session; after the mark, the bytes of the file.
    let sent = format!("/fixture-bytes\n\n[naparnik command]\n{REQUEST}");
    assert_eq!(parent_text(&file), [sent.as_str()]);

    let pending = submit(&mut editor, "/fixture-tool", at + Duration::from_secs(2));
    assert!(
        pending
            .iter()
            .any(|e| matches!(e, AppEffect::Host(HostRequest::SkillTools { id: 1, .. })))
    );

    let tool = skill_results(&mut editor, 1);

    assert!(matches!(parent_text(&tool).as_slice(), [only] if only.contains(REQUEST)));
    Ok(())
}

#[test]
fn a_phrase_during_a_turn_waits_in_the_queue() {
    let at = Instant::now();
    let mut editor = app();
    let queue = MessageQueue::default();
    editor.set_queue(queue.clone());
    editor.handle(AppInput::Engine(Event::TurnStarted));
    let effects = submit(&mut editor, REQUEST, at);

    assert!(parent_text(&effects).is_empty());
    assert!(editor.input.is_empty());
    assert_eq!(queue.take_messages()[0].text, REQUEST);
}

const PHRASES: [&str; 22] = [
    "Объясни, для чего нужны src/main.rs и src/tests.rs",
    "Для src/main.rs и src/tests.rs добавь пример",
    "Разрешаю запустить тесты",
    "Отклоняю второй вариант",
    "Объясни как работает go-redis",
    "Объясни как работает cp-tools",
    "Отклоняю 2-й вариант",
    "Разрешаю 1-2 попытки",
    "Разрешаю 2 минуты",
    "Отклоняю 123456 изменений",
    "Объясни cp-1251 и go-redis/v9",
    "Разрешаю использовать go-redis",
    "Разрешаю",
    "Отклоняю",
    REQUEST,
    "Поручи агенту в src/main.rs добавить короткий ключ -V",
    "Распланируй и делегируй проверку кода разным агентам?",
    "Запусти агента только с текстом: почему лёд плавает?",
    "Отмени делегирование",
    "start an agent to find the  tool registry",
    "Launch an agent to fix a typo in src/main.rs",
    "Plan and delegate the review of \"src\"",
];

#[test]
fn typed_pasted_and_recalled_phrases_reach_the_model() {
    let at = Instant::now();
    for phrase in PHRASES {
        let mut typed = app();
        assert_eq!(parent_text(&submit(&mut typed, phrase, at)), [phrase]);
        assert_eq!(typed.input.history(), [phrase]);
        assert!(typed.input.is_empty());

        let mut pasted = app();
        let lines = format!("{phrase}\nи ответь  кратко");
        pasted.handle(AppInput::Paste(lines.clone()));
        let effects = press(&mut pasted, KeyCode::Enter, at);

        assert_eq!(parent_text(&effects), [lines]);

        let mut recalled = app();
        recalled.input.set_history(vec![phrase.to_owned()]);
        press(&mut recalled, KeyCode::Up, at - Duration::from_secs(1));
        let effects = press(&mut recalled, KeyCode::Enter, at);

        assert_eq!(parent_text(&effects), [phrase]);
    }
}

#[test]
fn research_prints_usage_or_sends_one_request() {
    let at = Instant::now();
    let mut editor = app();
    let help = submit(&mut editor, "/research", at);
    no_input(&help);
    assert!(
        help.iter()
            .any(|effect| matches!(effect, AppEffect::InsertHistory(lines)
        if lines.iter().any(|line| line.to_string().trim() == "/research <вопрос>")))
    );
    let effects = submit(
        &mut editor,
        "/research Где код?",
        at + Duration::from_secs(2),
    );
    assert_eq!(
        parent_text(&effects),
        [
            "/research Где код?\n\n[naparnik command]\nStart one run_agent with role \
             \"research\" to answer this question:\nГде код?"
        ]
    );
}
