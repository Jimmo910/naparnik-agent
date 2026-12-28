use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::{Chord, ChordKey, KeyAction, Keymap, PermissionMode};

use super::relabel;
use crate::app::{App, AppEffect, AppInput, AppOptions};

/// The keys of a `[keys]` section.
fn keys(section: &str) -> Keymap {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("config.toml");
    std::fs::write(&file, format!("[keys]\n{section}\n")).unwrap();
    let (map, warnings) = naparnik_core::config::read_keys(&file);
    assert!(warnings.is_empty(), "{warnings:?}");
    map
}

fn app(section: &str) -> App {
    let mut app = App::new(AppOptions {
        width: 80,
        height: 30,
        no_color: false,
        mode: PermissionMode::Ask,
        trusted: true,
    });
    app.set_keys(keys(section));
    app
}

fn press(app: &mut App, code: KeyCode, mods: KeyModifiers, at: &mut Instant) -> Vec<AppEffect> {
    *at += Duration::from_secs(1);
    app.handle(AppInput::Key(KeyEvent::new(code, mods), *at))
}

fn edits(effects: &[AppEffect]) -> bool {
    effects.iter().any(|e| matches!(e, AppEffect::Edit(_)))
}

#[test]
fn a_changed_key_works_and_the_old_one_no_longer_does() {
    let (mut app, mut at) = (app("editor = \"alt+p\""), Instant::now());
    let old = press(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL, &mut at);
    assert!(!edits(&old), "{old:?}");
    let new = press(&mut app, KeyCode::Char('p'), KeyModifiers::ALT, &mut at);
    assert!(edits(&new), "{new:?}");
    // The Russian layout types `з` on the key of `p`.
    let russian = press(&mut app, KeyCode::Char('з'), KeyModifiers::ALT, &mut at);
    assert!(edits(&russian), "{russian:?}");
}

#[test]
fn a_key_of_the_field_given_to_an_action_runs_the_action() {
    let (mut app, mut at) = (app("editor = \"ctrl+a\""), Instant::now());
    let fx = press(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL, &mut at);
    assert!(edits(&fx), "{fx:?}");
}

#[test]
fn another_key_cycles_the_mode() {
    let (mut app, mut at) = (app("mode = \"f2\""), Instant::now());
    let old = press(&mut app, KeyCode::BackTab, KeyModifiers::SHIFT, &mut at);
    assert!(old.is_empty(), "{old:?}");
    let new = press(&mut app, KeyCode::F(2), KeyModifiers::NONE, &mut at);
    assert!(!new.is_empty());
}

#[test]
fn an_open_dialog_keeps_its_keys() {
    let mut app = app("page_up = \"alt+u\"\nbottom = \"f9\"");
    let page_up = KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE);
    assert_eq!(app.remap(page_up), None);
    app.themes_open_for_test();
    assert_eq!(app.remap(page_up), Some(page_up));
    let f9 = KeyEvent::new(KeyCode::F(9), KeyModifiers::NONE);
    let end = KeyEvent::new(KeyCode::End, KeyModifiers::CONTROL);
    assert_eq!(app.remap(f9).map(|k| k.code), Some(KeyCode::End));
    assert_eq!(app.remap(end), None);
}

#[test]
fn the_scrolling_keys_stay_with_an_open_window() {
    let paged =
        "page_up = \"alt+u\"\npage_down = \"alt+d\"\ntop = \"pageup\"\nbottom = \"pagedown\"";
    for (section, codes) in [
        (paged, [KeyCode::PageUp, KeyCode::PageDown]),
        (
            "top = \"home\"\nbottom = \"end\"",
            [KeyCode::Home, KeyCode::End],
        ),
    ] {
        let mut app = app(section);
        app.themes_open_for_test();
        for code in codes {
            let key = KeyEvent::new(code, KeyModifiers::NONE);
            assert_eq!(app.remap(key), Some(key), "{section}");
        }
    }
}

#[test]
fn a_moved_key_with_nothing_to_do_is_consumed() {
    let (mut app, mut at) = (app("background = \"f5\"\ntop = \"f9\""), Instant::now());
    app.input.set_text("ab");
    press(&mut app, KeyCode::F(5), KeyModifiers::NONE, &mut at);
    press(&mut app, KeyCode::F(9), KeyModifiers::NONE, &mut at);
    press(&mut app, KeyCode::Char('X'), KeyModifiers::SHIFT, &mut at);
    assert_eq!(app.input.text(), "abX", "the cursor stayed");
}

#[test]
fn help_explains_what_ctrl_u_erases() {
    let mut app = app("");
    let mut at = Instant::now();
    app.input.set_text("one\ntwo three");
    press(&mut app, KeyCode::Home, KeyModifiers::NONE, &mut at);
    press(&mut app, KeyCode::Right, KeyModifiers::NONE, &mut at);
    press(&mut app, KeyCode::Char('u'), KeyModifiers::CONTROL, &mut at);
    assert_eq!(app.input.text(), "one\nwo three");
    assert!(crate::text::KEYS.lines().any(|line| {
        line.contains("Ctrl+U") && line.contains("от курсора до начала строки")
    }));
}

#[test]
fn help_and_hints_name_the_keys_in_force() {
    let map = keys("editor = \"ctrl+b\"\nbackground = \"ctrl+g\"\nfind_next = \"f5\"");
    assert_eq!(
        map.key(KeyAction::Editor),
        Chord::new(true, false, false, ChordKey::Char('b'))
    );
    let help = relabel(&map, crate::text::KEYS);
    assert!(help.contains("Ctrl+B                править"), "{help}");
    assert!(help.contains("Ctrl+G                команду"), "{help}");
    assert_eq!(relabel(&map, "F3/Shift+F3"), "F5/Shift+F3");
    assert_eq!(
        relabel(&Keymap::default(), crate::text::KEYS),
        crate::text::KEYS
    );
}
