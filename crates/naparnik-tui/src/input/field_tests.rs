//! The input field's history search, big pastes, Ctrl+C and history file sink.

use std::sync::{Arc, Mutex};

use crossterm::event::{KeyCode, KeyModifiers};
use ratatui::layout::Position;

use super::render::tests::draw;
use super::tests::{ctrl, key, press, shown, typed};
use super::{InputAction, InputState};

fn lines(n: usize) -> String {
    (1..=n)
        .map(|i| format!("строка {i}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Sends what the field holds.
fn send(s: &mut InputState) -> String {
    match s.handle_key(key(KeyCode::Enter)) {
        InputAction::Submit(text) => text,
        other => panic!("not sent: {other:?}"),
    }
}

/// The keys as the app feeds them from a terminal that types a paste (Windows).
fn burst(s: &mut InputState, text: &str) {
    for (n, c) in text.chars().enumerate() {
        s.burst_key(n > 0);
        s.handle_key(if c == '\n' {
            press(KeyCode::Enter, KeyModifiers::SHIFT)
        } else {
            key(KeyCode::Char(c))
        });
    }
}

#[test]
fn returned_pastes_keep_their_text_and_do_not_turn_into_typed_mentions() {
    let mut s = InputState::new();
    let unknown = format!("@s:a {}", "я".repeat(3000));
    typed(&mut s, "draft ");
    s.paste(&lines(12));
    s.bring_back(std::slice::from_ref(&unknown));
    assert_eq!(s.text().matches("[вставка ").count(), 2);
    assert_eq!(send(&mut s), format!("{unknown}\n\ndraft {}", lines(12)));
    assert!(!s.take_typed().unwrap().contains("@s:a"));
}

#[test]
fn unchanged_frames_share_the_field_layout_until_edit_or_resize() {
    use super::layout::WRAPS;

    let mut s = InputState::new();
    s.set_text(&lines(120));
    WRAPS.with(|count| count.set(0));
    for _ in 0..10 {
        draw(&s, 50, None);
    }
    assert_eq!(WRAPS.with(std::cell::Cell::get), 1);
    s.handle_key(key(KeyCode::Left));
    draw(&s, 50, None);
    assert_eq!(WRAPS.with(std::cell::Cell::get), 1);
    draw(&s, 40, None);
    s.set_text("x");
    assert_eq!(draw(&s, 40, None).0, ["› x"]);
    assert_eq!(WRAPS.with(std::cell::Cell::get), 3);
}

#[test]
fn a_big_paste_is_a_placeholder_and_is_sent_in_full() {
    let mut s = InputState::new();
    typed(&mut s, "вот: ");
    s.paste(&lines(10));
    assert!(s.text().contains("строка 10"), "{}", s.text());
    s.clear();
    typed(&mut s, "вот: ");
    s.paste(&lines(120));
    assert_eq!(shown(&s), "вот: [вставка 1, 120 строк]|");
    s.handle_key(key(KeyCode::Left));
    assert_eq!(shown(&s), "вот: |[вставка 1, 120 строк]");
    s.handle_key(key(KeyCode::Right));
    typed(&mut s, "!");
    s.paste(&lines(21));
    assert!(
        s.text().ends_with("![вставка 2, 21 строка]"),
        "{}",
        s.text()
    );
    s.handle_key(key(KeyCode::Backspace));
    assert_eq!(shown(&s), "вот: [вставка 1, 120 строк]!|");
    let full = format!("вот: {}!", lines(120));
    assert_eq!(s.expanded_text(), full);
    assert_eq!(send(&mut s), full);
    assert_eq!(s.history(), [full]);
    // Up brings it back short, ready to be sent again in full.
    s.handle_key(key(KeyCode::Up));
    assert_eq!(s.text(), "вот: [вставка 1, 120 строк]!");
}

#[test]
fn a_long_paste_of_few_lines_is_folded_too() {
    let mut s = InputState::new();
    let short = "ж".repeat(2000);
    s.paste(&short);
    assert_eq!(s.text(), short);
    s.clear();
    let long = format!("{}\n{}", "ж".repeat(2000), "x".repeat(1002));
    s.paste(&long);
    assert_eq!(shown(&s), "[вставка 1, 3003 знака]|");
    assert_eq!(s.expanded_text(), long);
}

#[test]
fn a_paste_typed_in_a_burst_is_folded_when_it_ends() {
    let mut s = InputState::new();
    s.burst_key(false);
    s.handle_key(key(KeyCode::Char('>')));
    burst(&mut s, &lines(11));
    s.burst_over();
    assert_eq!(shown(&s), ">[вставка 1, 11 строк]|");
    assert_eq!(s.expanded_text(), format!(">{}", lines(11)));
    // The next key that is not part of a burst ends one too.
    burst(&mut s, &lines(12));
    s.burst_key(false);
    s.handle_key(key(KeyCode::Char('.')));
    assert_eq!(s.text(), ">[вставка 1, 11 строк][вставка 2, 12 строк].");
    // Short ones and typing stay as they are; a recalled long message is not a paste.
    s.clear();
    burst(&mut s, "a\nb");
    s.burst_over();
    assert_eq!(s.text(), "a\nb");
    s.set_history(vec![lines(12)]);
    s.clear();
    s.burst_key(false);
    s.handle_key(key(KeyCode::Up));
    s.burst_over();
    assert_eq!(s.text(), lines(12));
}

#[test]
fn a_hidden_exclamation_mark_does_not_become_a_command() {
    let mut s = InputState::new();
    s.paste(&format!("!{}", lines(11)));
    assert_eq!(s.text(), "[вставка 1, 11 строк]");
    assert_eq!(send(&mut s), format!("\n!{}", lines(11)));
}

#[test]
fn ctrl_c_text_comes_back_with_up_and_is_not_written() {
    let written = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&written);
    let mut s = InputState::new();
    s.set_history_sink(Box::new(move |text: &str| {
        sink.lock().unwrap().push(text.to_owned());
    }));
    typed(&mut s, "отправленное");
    send(&mut s);
    typed(&mut s, "черновик ");
    s.paste(&lines(11));
    s.discard();
    assert!(s.is_empty());
    s.handle_key(key(KeyCode::Up));
    assert_eq!(s.text(), "черновик [вставка 1, 11 строк]");
    s.handle_key(key(KeyCode::Down));
    assert!(s.is_empty());
    typed(&mut s, "/find x");
    send(&mut s);
    assert_eq!(*written.lock().unwrap(), ["отправленное"]);
}

#[test]
fn the_draft_keeps_its_paste_while_browsing() {
    let mut s = InputState::new();
    s.set_history(vec!["old".into()]);
    s.paste(&lines(11));
    s.handle_key(key(KeyCode::Up));
    s.handle_key(key(KeyCode::Up));
    assert_eq!(s.text(), "old");
    s.handle_key(key(KeyCode::Down));
    assert_eq!(s.text(), "[вставка 1, 11 строк]");
    assert_eq!(s.expanded_text(), lines(11));
    // Unchanged in the external editor it stays short; changed, it is the new text.
    s.apply_edit(&lines(11));
    assert_eq!(s.text(), "[вставка 1, 11 строк]");
    s.apply_edit("новый текст\r\n2");
    assert_eq!(s.text(), "новый текст\n2");
}

#[test]
fn ctrl_r_searches_as_you_type_and_ctrl_r_again_goes_older() {
    let mut s = InputState::new();
    s.set_history(
        [
            "Cargo test",
            "git status",
            "cargo build",
            "cargo build",
            "ls",
        ]
        .map(String::from)
        .to_vec(),
    );
    typed(&mut s, "черновик");
    s.handle_key(ctrl('r'));
    assert!(s.is_popup_open());
    assert_eq!(s.text(), "черновик");
    typed(&mut s, "CARGO");
    assert_eq!(s.text(), "cargo build");
    s.handle_key(ctrl('r'));
    assert_eq!(s.text(), "Cargo test");
    s.handle_key(ctrl('r'));
    assert_eq!(s.text(), "Cargo test");
    let (screen, cursor) = draw(&s, 80, None);
    assert_eq!(screen[0], "› Cargo test");
    assert!(
        screen[1].starts_with("  Поиск в истории: CARGO  не найдено"),
        "{screen:?}"
    );
    assert_eq!(cursor, Position { x: 24, y: 1 });
    // Enter takes it into the field and sends nothing.
    assert_eq!(s.handle_key(key(KeyCode::Enter)), InputAction::Handled);
    assert!(!s.is_popup_open());
    assert_eq!(shown(&s), "Cargo test|");
    assert_eq!(s.history().len(), 5);
}

#[test]
fn esc_and_ctrl_c_leave_the_field_as_it_was() {
    let mut s = InputState::new();
    s.set_history(vec!["привет мир".into()]);
    typed(&mut s, "ab");
    s.handle_key(key(KeyCode::Left));
    for leave in [key(KeyCode::Esc), ctrl('c')] {
        s.handle_key(ctrl('r'));
        s.paste("мир\nещё");
        assert_eq!(s.text(), "привет мир");
        assert_eq!(s.handle_key(leave), InputAction::Handled);
        assert_eq!(shown(&s), "a|b");
    }
    // A query that no longer matches keeps the match; an empty one shows the draft.
    s.handle_key(ctrl('r'));
    typed(&mut s, "мирz");
    assert_eq!(s.text(), "привет мир");
    for _ in 0..4 {
        s.handle_key(key(KeyCode::Backspace));
    }
    assert_eq!(s.text(), "ab");
    s.handle_key(ctrl('r'));
    assert_eq!(s.text(), "привет мир");
}
