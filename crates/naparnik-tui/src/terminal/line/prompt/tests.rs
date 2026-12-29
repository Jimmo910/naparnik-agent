use std::time::Duration;

use crossterm::event::KeyEvent;

use super::*;

fn press(state: &mut State, code: KeyCode, at: Instant, out: &mut Vec<u8>) -> Option<Input> {
    let key = KeyEvent::new(code, KeyModifiers::NONE);
    let mut pass = PassContext::default();
    if matches!(code, KeyCode::Char(_)) {
        pass.text_at = Some(at);
    }
    state.handle(AppInput::Key(key, at), pass, at, out).unwrap()
}

fn across_question(tail: &str, gap: u64) {
    let mut out = Vec::new();
    let mut state = State::default();
    let mut at = Instant::now() - Duration::from_millis(4 * gap);
    for c in "всег".chars() {
        at += Duration::from_millis(gap);
        press(&mut state, KeyCode::Char(c), at, &mut out);
    }
    state.show(&mut out, "Pick? ", true).unwrap();
    let shown = state.saved.as_ref().unwrap().shown;
    at = shown + Duration::from_millis(if gap == 0 { 1 } else { 50 });
    for c in tail.chars() {
        press(&mut state, KeyCode::Char(c), at, &mut out);
        at += Duration::from_millis(gap);
    }
    let enter = shown + Duration::from_millis(750);
    assert!(press(&mut state, KeyCode::Enter, enter, &mut out).is_none());
    assert!(state.field.text.is_empty());
    assert!(out.ends_with(b"Pick? "));
    let answer = enter + Duration::from_secs(1);
    press(&mut state, KeyCode::Char('y'), answer, &mut out);
    let sent = press(&mut state, KeyCode::Enter, answer + ANSWER_DELAY, &mut out);
    assert!(matches!(sent, Some(Input::Submit(s)) if s.text == "y" && !s.pasted));
    state.dismiss(&mut out).unwrap();
    assert_eq!(state.field.text.text(), format!("всег{tail}"));
    assert_eq!(state.field.text.pace.came_fast(), gap == 0);
}

#[test]
fn letters_stay_with_the_draft_until_typing_pauses() {
    for tail in ["да", "y", "a", "н", "ф", "1"] {
        across_question(tail, 90);
    }
}

#[test]
fn a_burst_keeps_its_pace_and_full_text_across_a_question() {
    for tail in ["да", "y", "a", "н", "ф", "1"] {
        across_question(tail, 0);
    }
}

#[test]
fn a_marked_paste_and_its_separators_return_in_the_draft() {
    let mut state = State::default();
    let mut out = Vec::new();
    state.show(&mut out, "Pick? ", true).unwrap();
    let shown = state.saved.as_ref().unwrap().shown;
    let at = shown + Duration::from_millis(100);
    let pass = PassContext {
        text_at: Some(at),
        ..PassContext::default()
    };
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    for input in [AppInput::Paste("начало".into()), AppInput::Key(enter, at)] {
        assert!(state.handle(input, pass, at, &mut out).unwrap().is_none());
    }
    press(
        &mut state,
        KeyCode::Char('н'),
        at + Duration::from_millis(30),
        &mut out,
    );
    assert!(
        press(
            &mut state,
            KeyCode::Enter,
            at + Duration::from_secs(8),
            &mut out
        )
        .is_none()
    );
    state.dismiss(&mut out).unwrap();
    assert_eq!(state.field.text.text(), "начало\nн");
    assert!(state.field.marked);
}

#[test]
fn a_fresh_key_after_the_pause_answers_with_a_saved_draft() {
    let mut state = State::default();
    let mut out = Vec::new();
    press(&mut state, KeyCode::Char('x'), Instant::now(), &mut out);
    state.show(&mut out, "Pick? ", true).unwrap();
    let at = state.saved.as_ref().unwrap().shown + Duration::from_millis(600);
    press(&mut state, KeyCode::Char('y'), at, &mut out);
    let sent = press(&mut state, KeyCode::Enter, at + ANSWER_DELAY, &mut out);
    assert!(matches!(sent, Some(Input::Submit(s)) if s.text == "y" && !s.pasted));
    state.dismiss(&mut out).unwrap();
    assert_eq!(state.field.text.text(), "x");
}

#[test]
fn the_pause_starts_again_with_each_new_part_of_the_draft() {
    let mut state = State::default();
    let mut out = Vec::new();
    state.show(&mut out, "Answer? ", true).unwrap();
    let shown = state.saved.as_ref().unwrap().shown;
    for ms in [400, 800, 1200] {
        let at = shown + Duration::from_millis(ms);
        press(&mut state, KeyCode::Char('x'), at, &mut out);
    }
    let at = shown + Duration::from_millis(1800);
    press(&mut state, KeyCode::Char('y'), at, &mut out);
    let sent = press(&mut state, KeyCode::Enter, at + ANSWER_DELAY, &mut out);
    assert!(matches!(sent, Some(Input::Submit(s)) if s.text == "y"));
    state.dismiss(&mut out).unwrap();
    assert_eq!(state.field.text.text(), "xxx");
}
