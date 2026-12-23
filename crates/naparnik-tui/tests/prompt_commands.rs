//! `/init`, `/review` and `/commit` in the TUI: the screen shows the typed line, the model gets
//! the instruction.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{Event, Op};
use naparnik_core::slash::{Command, parse};
use naparnik_tui::{App, AppEffect, AppInput, AppOptions};

fn app() -> App {
    App::new(AppOptions {
        width: 120,
        height: 40,
        no_color: true,
        mode: PermissionMode::Ask,
        trusted: true,
    })
}

fn press(app: &mut App, code: KeyCode, at: Instant) -> Vec<AppEffect> {
    app.handle(AppInput::Key(KeyEvent::new(code, KeyModifiers::NONE), at))
}

fn type_text(app: &mut App, text: &str, at: Instant) {
    for ch in text.chars() {
        press(app, KeyCode::Char(ch), at);
    }
}

fn submit(app: &mut App, text: &str) -> Vec<AppEffect> {
    let at = Instant::now();
    type_text(app, text, at);
    press(app, KeyCode::Enter, at + Duration::from_secs(1))
}

fn sent(effects: &[AppEffect]) -> Vec<&str> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            AppEffect::SendOp(Op::UserInput { text }) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn screen(effects: &[AppEffect]) -> String {
    effects
        .iter()
        .filter_map(|effect| match effect {
            AppEffect::InsertHistory(lines) => Some(lines),
            _ => None,
        })
        .flatten()
        .map(|line| format!("{line}\n"))
        .collect()
}

#[test]
fn a_command_sends_one_message_and_shows_what_was_typed() {
    for line in ["/init", "/review main", "/commit поправил тесты"] {
        let Some(Command::Prompt(message)) = parse(line) else {
            panic!("{line} is not a command");
        };
        let effects = submit(&mut app(), line);
        assert_eq!(sent(&effects), [message.as_str()], "{line}");
        let shown = screen(&effects);
        assert!(shown.contains(&format!("› {line}")), "{shown}");
        assert!(!shown.contains("naparnik command"), "{shown}");
    }
}

#[test]
fn the_commands_are_in_help_and_hints() {
    let help = screen(&submit(&mut app(), "/help"));
    for name in ["/init", "/review", "/commit"] {
        assert!(help.contains(name), "{help}");
    }
    // Tab completes a hint and adds a space.
    for (start, name) in [
        ("/init", "/init "),
        ("/revie", "/review "),
        ("/commi", "/commit "),
    ] {
        let mut editor = app();
        let at = Instant::now();
        type_text(&mut editor, start, at);
        press(&mut editor, KeyCode::Tab, at + Duration::from_secs(1));
        assert_eq!(editor.input.text(), name, "{start}");
    }
}

#[test]
fn a_command_during_a_turn_waits_for_its_end() {
    let mut editor = app();
    editor.handle(AppInput::Engine(Event::TurnStarted));
    let effects = submit(&mut editor, "/review");
    assert!(sent(&effects).is_empty());
    assert_eq!(editor.input.text(), "");
}
