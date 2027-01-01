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
    let answer = enter + Duration::from_millis(1500);
    press(&mut state, KeyCode::Char('y'), answer, &mut out);
    let sent = press(&mut state, KeyCode::Enter, answer + ANSWER_DELAY, &mut out);
    assert!(matches!(sent, Some(Input::Submit(s)) if s.text == "y" && !s.pasted));
    assert!(state.dismiss(&mut out).unwrap());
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
    press(
        &mut state,
        KeyCode::Char('x'),
        Instant::now() - Duration::from_secs(10),
        &mut out,
    );
    state.show(&mut out, "Pick? ", true).unwrap();
    let at = state.saved.as_ref().unwrap().shown + Duration::from_millis(1500);
    press(&mut state, KeyCode::Char('y'), at, &mut out);
    let sent = press(&mut state, KeyCode::Enter, at + ANSWER_DELAY, &mut out);
    assert!(matches!(sent, Some(Input::Submit(s)) if s.text == "y" && !s.pasted));
    assert!(!state.dismiss(&mut out).unwrap());
    assert_eq!(state.field.text.text(), "x");
}

fn old_paste(marked: bool) -> State {
    let mut state = State::default();
    let at = Instant::now() - Duration::from_secs(10);
    if marked {
        state
            .handle(
                AppInput::Paste("text".into()),
                PassContext::default(),
                at,
                &mut Vec::new(),
            )
            .unwrap();
    } else {
        for c in "text".chars() {
            press(&mut state, KeyCode::Char(c), at, &mut Vec::new());
        }
    }
    state
}

#[test]
fn a_pasted_or_fast_draft_requests_one_repeat_after_a_pause() {
    for marked in [true, false] {
        let mut state = old_paste(marked);
        let mut out = Vec::new();
        for first in [true, false] {
            assert_eq!(state.show(&mut out, "Pick? ", true).unwrap(), first);
            let shown = state.saved.as_ref().unwrap().shown;
            let answer = shown + Duration::from_secs(2);
            press(&mut state, KeyCode::Char('y'), answer, &mut out);
            let sent = press(&mut state, KeyCode::Enter, answer + ANSWER_DELAY, &mut out);
            assert!(matches!(sent, Some(Input::Submit(s)) if s.text == "y" && !s.pasted));
            assert!(!state.dismiss(&mut out).unwrap());
            assert_eq!(state.field.text.text(), "text");
            assert_eq!(state.field.marked, marked);
            assert_eq!(state.field.text.pace.came_fast(), !marked);
        }
    }
}

#[test]
fn a_repeated_question_waits_for_a_fresh_pause() {
    let mut state = old_paste(true);
    let mut out = Vec::new();
    assert!(state.show(&mut out, "Pick? ", true).unwrap());
    let at = state.saved.as_ref().unwrap().shown + Duration::from_secs(2);
    press(&mut state, KeyCode::Char('a'), at, &mut out);
    let sent = press(&mut state, KeyCode::Enter, at + ANSWER_DELAY, &mut out);
    assert!(matches!(sent, Some(Input::Submit(_))));
    assert!(!state.dismiss(&mut out).unwrap());
    state.show(&mut out, "Pick? ", true).unwrap();
    let shown = state.saved.as_ref().unwrap().shown;
    finish_draft(state, shown + Duration::from_millis(1499), "y", "texty");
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
    let at = shown + Duration::from_millis(2700);
    press(&mut state, KeyCode::Char('y'), at, &mut out);
    let sent = press(&mut state, KeyCode::Enter, at + ANSWER_DELAY, &mut out);
    assert!(matches!(sent, Some(Input::Submit(s)) if s.text == "y"));
    state.dismiss(&mut out).unwrap();
    assert_eq!(state.field.text.text(), "xxx");
}

fn question(draft: &str) -> (State, Instant) {
    question_with_draft_at(draft, Instant::now())
}

fn question_with_draft_at(draft: &str, at: Instant) -> (State, Instant) {
    let mut state = State::default();
    for c in draft.chars() {
        press(&mut state, KeyCode::Char(c), at, &mut Vec::new());
    }
    state.show(&mut Vec::new(), "Pick? ", true).unwrap();
    let shown = state.saved.as_ref().unwrap().shown;
    (state, shown)
}

fn key(state: &mut State, event: KeyEvent, at: Instant) {
    assert!(
        state
            .handle(
                AppInput::Key(event, at),
                PassContext::default(),
                at,
                &mut Vec::new()
            )
            .unwrap()
            .is_none()
    );
}

fn refused_question(draft: &str, paste: &str) -> (Prompt, Instant) {
    let (mut state, shown) = question(draft);
    let mut out = Vec::new();
    let at = shown + DRAFT_QUIET;
    let input = AppInput::Paste(paste.into());
    let pass = PassContext {
        text_at: Some(at),
        ..PassContext::default()
    };
    assert!(state.handle(input, pass, at, &mut out).unwrap().is_none());
    let sent = press(&mut state, KeyCode::Enter, at + ANSWER_DELAY, &mut out);
    let Some(Input::Submit(line)) = sent else {
        panic!("expected a pasted line");
    };
    assert!(line.pasted);
    assert_eq!(line.text, paste);
    let prompt = Prompt(Arc::new(Mutex::new(state)));
    prompt.dismiss_refused(&line.text).unwrap();
    let mut state = prompt.lock().unwrap();
    state.show(&mut out, "Pick? ", true).unwrap();
    assert!(state.field.text.is_empty());
    let shown = state.saved.as_ref().unwrap().shown;
    drop(state);
    (prompt, shown)
}

fn answer_yes(prompt: &Prompt, at: Instant) -> Instant {
    let mut state = prompt.lock().unwrap();
    let mut out = Vec::new();
    assert!(press(&mut state, KeyCode::Char('y'), at, &mut out).is_none());
    let enter = at + ANSWER_DELAY;
    let sent = press(&mut state, KeyCode::Enter, enter, &mut out);
    assert!(matches!(sent, Some(Input::Submit(s)) if s.text == "y" && !s.pasted));
    enter
}

fn check_restored_paste(draft: &str, paste: &str, delay: Duration) {
    let (prompt, shown) = refused_question(draft, paste);
    let enter = answer_yes(&prompt, shown + delay);
    assert!(!prompt.dismiss().unwrap());
    let mut state = prompt.lock().unwrap();
    let mut out = Vec::new();
    let stray = enter + Duration::from_millis(10);
    let expected = format!("{draft}{paste}");
    assert!(press(&mut state, KeyCode::Enter, stray, &mut out).is_none());
    assert!(String::from_utf8_lossy(&out).contains(text::PASTE_RETRY));
    assert_eq!(state.field.text.text(), expected);
    assert!(state.field.marked);
    let sent = press(&mut state, KeyCode::Enter, stray + ANSWER_DELAY, &mut out);
    assert!(matches!(sent, Some(Input::Submit(s)) if s.text == expected && s.pasted));
}

#[test]
fn a_refused_command_needs_confirmation_in_an_empty_draft() {
    check_restored_paste("", "!cmd", ANSWER_DELAY);
    check_restored_paste("", "/quit", ANSWER_DELAY);
}

#[test]
fn a_refused_message_needs_confirmation_in_an_existing_draft() {
    check_restored_paste("x", " more", DRAFT_QUIET);
}

#[test]
fn escape_interrupts_when_only_refused_text_is_waiting() {
    let (prompt, shown) = refused_question("", "kept");
    let at = shown + Duration::from_millis(100);
    let mut out = Vec::new();
    let action = press(&mut prompt.lock().unwrap(), KeyCode::Esc, at, &mut out);
    assert!(matches!(action, Some(Input::Interrupt)));
    assert!(!String::from_utf8_lossy(&out).contains("Ctrl+C"));
    prompt.dismiss().unwrap();
    assert_eq!(prompt.lock().unwrap().field.text.text(), "kept");
}

#[test]
fn ctrl_d_keeps_input_open_when_only_refused_text_is_waiting() {
    let (prompt, shown) = refused_question("", "kept");
    let ctrl_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
    key(&mut prompt.lock().unwrap(), ctrl_d, shown + ANSWER_DELAY);
    prompt.dismiss().unwrap();
    assert_eq!(prompt.lock().unwrap().field.text.text(), "kept");
}

#[test]
fn late_keys_and_refused_text_both_survive_consumer_dismissal() {
    let (prompt, shown) = refused_question("", "kept");
    let enter = answer_yes(&prompt, shown + ANSWER_DELAY);
    {
        let mut state = prompt.lock().unwrap();
        assert!(state.saved.is_none());
        let at = enter + Duration::from_millis(10);
        assert!(press(&mut state, KeyCode::Char('x'), at, &mut Vec::new()).is_none());
    }
    prompt.dismiss().unwrap();
    assert_eq!(prompt.lock().unwrap().field.text.text(), "xkept");
}

fn finish_draft(mut state: State, at: Instant, tail: &str, expected: &str) {
    let mut out = Vec::new();
    let mut when = at;
    for c in tail.chars() {
        assert!(press(&mut state, KeyCode::Char(c), when, &mut out).is_none());
        when += Duration::from_millis(90);
    }
    assert!(state.field.text.is_empty());
    assert!(press(&mut state, KeyCode::Enter, when, &mut out).is_none());
    assert!(state.dismiss(&mut out).unwrap());
    assert_eq!(state.field.text.text(), expected);
}

#[test]
fn holding_backspace_edits_the_saved_line() {
    use crossterm::event::KeyEventKind;
    for gap in [30, 600, 1400] {
        let (mut state, shown) = question("не надо, нет");
        for ms in (30..=600).step_by(30) {
            let mut back = KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE);
            if ms > 30 {
                back.kind = KeyEventKind::Repeat;
            }
            key(&mut state, back, shown + Duration::from_millis(ms));
        }
        finish_draft(state, shown + Duration::from_millis(600 + gap), "да", "да");
        let (mut state, shown) = question("не надо, нет");
        for ms in [30, 315, 600] {
            press(
                &mut state,
                KeyCode::Backspace,
                shown + Duration::from_millis(ms),
                &mut Vec::new(),
            );
        }
        finish_draft(
            state,
            shown + Duration::from_millis(600 + gap),
            "да",
            "не надо, да",
        );
    }
}

#[test]
fn editing_and_cursor_keys_each_start_the_pause_again() {
    use KeyCode::{Backspace, Char, Delete, End, Home, Left, Right};
    for gap in [300, 600, 1400] {
        let (mut state, shown) = question("draft ");
        let mut out = Vec::new();
        press(
            &mut state,
            Char('x'),
            shown + Duration::from_millis(100),
            &mut out,
        );
        press(
            &mut state,
            Backspace,
            shown + Duration::from_millis(400),
            &mut out,
        );
        finish_draft(
            state,
            shown + Duration::from_millis(400 + gap),
            "y",
            "draft y",
        );
    }
    let (mut state, mut at) = question("abcd");
    for code in [Home, Delete, End, Left, Left, Right, Delete] {
        at += Duration::from_millis(1300);
        press(&mut state, code, at, &mut Vec::new());
    }
    finish_draft(state, at + Duration::from_secs(1), "a", "bca");
    for (ctrl, expected) in [('w', "one y"), ('u', "y")] {
        let (mut state, shown) = question("one two");
        key(
            &mut state,
            KeyEvent::new(Char(ctrl), KeyModifiers::CONTROL),
            shown + Duration::from_secs(1),
        );
        finish_draft(state, shown + Duration::from_secs(2), "y", expected);
    }
}

#[test]
fn enter_between_two_lines_restarts_the_pause() {
    for gap in [220, 600, 1400] {
        let (mut state, shown) = question("строка");
        let mut out = Vec::new();
        press(
            &mut state,
            KeyCode::Char('1'),
            shown + Duration::from_millis(300),
            &mut out,
        );
        assert!(
            press(
                &mut state,
                KeyCode::Enter,
                shown + Duration::from_millis(600),
                &mut out
            )
            .is_none()
        );
        assert!(
            String::from_utf8(out)
                .unwrap()
                .contains(text::DRAFT_CONTINUED.trim())
        );
        finish_draft(
            state,
            shown + Duration::from_millis(600 + gap),
            "да",
            "строка1да",
        );
    }
}

#[test]
fn a_word_or_a_single_delayed_character_continues_the_line() {
    for gap in [30, 600, 1400, 1499] {
        for tail in ["1", "да", "y", "a", "н", "всегда"] {
            let (state, shown) = question("выбери вариант ");
            finish_draft(
                state,
                shown + Duration::from_millis(gap),
                tail,
                &format!("выбери вариант {tail}"),
            );
        }
    }
}

#[test]
fn a_recent_draft_marks_the_next_submission_even_after_a_pause() {
    for draft in ["", "x"] {
        let (mut state, shown) = question(draft);
        let answer = shown
            + if draft.is_empty() {
                ANSWER_DELAY
            } else {
                Duration::from_millis(1500)
            };
        let mut out = Vec::new();
        press(&mut state, KeyCode::Char('y'), answer, &mut out);
        let sent = press(&mut state, KeyCode::Enter, answer + ANSWER_DELAY, &mut out);
        assert!(matches!(sent, Some(Input::Submit(s)) if s.text == "y"));
        assert_eq!(state.dismiss(&mut out).unwrap(), !draft.is_empty());
    }
}

#[test]
fn idle_notice_needs_no_enter_and_is_shown_once_per_run() {
    for label in ["Comment? ", "Other? ", "Path? "] {
        let mut state = State::default();
        let mut out = Vec::new();
        state.show(&mut out, label, true).unwrap();
        let shown = state.saved.as_ref().unwrap().shown;
        let first = shown + Duration::from_millis(100);
        press(&mut state, KeyCode::Char('x'), first, &mut out);
        let last = first + Duration::from_millis(400);
        state
            .handle(
                AppInput::Paste("abc".into()),
                PassContext::default(),
                last,
                &mut out,
            )
            .unwrap();
        out.clear();
        state
            .hint_if_due(first + Duration::from_millis(1500), &mut out)
            .unwrap();
        assert!(out.is_empty());
        state
            .hint_if_due(last + Duration::from_millis(1500), &mut out)
            .unwrap();
        assert!(state.hint_deadline().is_none());
        let hint = String::from_utf8(out).unwrap();
        assert_eq!(hint.matches(text::DRAFT_CONTINUED.trim()).count(), 1);
        assert!(
            hint.contains("Ответьте, когда пройдёт около двух секунд после последней клавиши.")
        );
        assert!(hint.ends_with(label));
        assert!(state.field.text.is_empty());
        state.dismiss(&mut Vec::new()).unwrap();
        assert_eq!(state.field.text.text(), "xabc");
    }
}

#[test]
fn eof_respects_the_saved_line() {
    for draft in ["draft", ""] {
        let (mut state, shown) = question(draft);
        let ctrl_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        let at = shown + Duration::from_secs(2);
        let action = state
            .handle(
                AppInput::Key(ctrl_d, at),
                PassContext::default(),
                at,
                &mut Vec::new(),
            )
            .unwrap();
        assert_eq!(matches!(action, Some(Input::End)), draft.is_empty());
        state.dismiss(&mut Vec::new()).unwrap();
        assert_eq!(state.field.text.text(), draft);
    }
}

#[test]
fn escape_without_a_draft_explains_how_to_answer_or_interrupt() {
    let (mut state, shown) = question("");
    let mut out = Vec::new();
    let at = shown + ANSWER_DELAY;
    assert!(press(&mut state, KeyCode::Esc, at, &mut out).is_none());
    let notice = String::from_utf8(out).unwrap();
    assert!(notice.contains("Введите ответ и нажмите Enter. Ctrl+C прервёт работу."));
    assert_eq!(notice.matches("Ctrl+C").count(), 1);
    assert!(notice.ends_with("Pick? "));
    let mut out = Vec::new();
    let answer = at + ANSWER_DELAY;
    press(&mut state, KeyCode::Char('n'), answer, &mut out);
    let sent = press(&mut state, KeyCode::Enter, answer + ANSWER_DELAY, &mut out);
    assert!(matches!(sent, Some(Input::Submit(s)) if s.text == "n" && !s.pasted));
}

#[test]
fn escape_interrupts_a_question_with_a_draft_at_once() {
    for ms in [100, 2000] {
        let (mut state, shown) = question("draft");
        let mut out = Vec::new();
        let at = shown + Duration::from_millis(ms);
        if ms == 2000 {
            press(&mut state, KeyCode::Char('y'), at, &mut out);
        }
        let action = press(&mut state, KeyCode::Esc, at, &mut out);
        assert!(matches!(action, Some(Input::Interrupt)));
        assert!(!String::from_utf8_lossy(&out).contains("Ctrl+C"));
        assert!(state.field.text.is_empty());
        assert!(press(&mut state, KeyCode::Enter, at + ANSWER_DELAY, &mut out).is_none());
        let late = at + Duration::from_secs(2);
        press(&mut state, KeyCode::Char('x'), late, &mut out);
        assert!(press(&mut state, KeyCode::Enter, late + ANSWER_DELAY, &mut out).is_none());
        assert!(state.hint_deadline().is_none());
        state.dismiss(&mut out).unwrap();
        assert_eq!(state.field.text.text(), "draftx");
    }
}

#[test]
fn escape_read_before_display_does_not_cancel_the_question() {
    let (mut empty, shown) = question("");
    let mut out = Vec::new();
    assert!(press(&mut empty, KeyCode::Esc, shown, &mut out).is_none());
    assert!(out.is_empty());

    let (mut state, shown) = question("draft");
    let mut out = Vec::new();
    assert!(press(&mut state, KeyCode::Esc, shown - ANSWER_DELAY, &mut out).is_none());
    finish_draft(state, shown + Duration::from_secs(1), "y", "drafty");
}

#[test]
fn typing_after_submission_belongs_to_the_next_draft() {
    let (mut state, shown) = question("");
    let mut out = Vec::new();
    let answer = shown + ANSWER_DELAY;
    press(&mut state, KeyCode::Char('n'), answer, &mut out);
    let enter = answer + ANSWER_DELAY;
    let sent = press(&mut state, KeyCode::Enter, enter, &mut out);
    assert!(matches!(sent, Some(Input::Submit(s)) if s.text == "n"));
    let next = enter + Duration::from_millis(10);
    press(&mut state, KeyCode::Char('x'), next, &mut out);
    press(&mut state, KeyCode::Left, next, &mut out);
    assert!(!state.dismiss(&mut out).unwrap());
    assert_eq!(state.field.text.text(), "x");
    assert_eq!(state.field.text.cursor(), 0);
    state.show(&mut out, "Comment? ", true).unwrap();
    let shown = state.saved.as_ref().unwrap().shown;
    finish_draft(state, shown + Duration::from_millis(1499), "y", "yx");
}

#[test]
fn a_resize_in_flight_applies_to_the_screen_that_returns() {
    let (mut state, shown) = question("abcdef");
    state
        .handle(
            AppInput::Resize(4, 5),
            PassContext::default(),
            shown,
            &mut Vec::new(),
        )
        .unwrap();
    let mut out = Vec::new();
    state.dismiss(&mut out).unwrap();
    assert!(out.ends_with(b"abcd\r\nef"));
}

#[test]
fn the_first_answer_character_needs_a_pause_after_non_text_keys_too() {
    for event in [
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Home, KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
    ] {
        let (mut state, shown) = question("draft");
        key(&mut state, event, shown + Duration::from_secs(2));
        finish_draft(state, shown + Duration::from_millis(3400), "y", "drafty");
    }
}

#[test]
fn existing_text_needs_the_full_pause_even_after_ten_seconds_idle() {
    let mut state = State::default();
    let mut out = Vec::new();
    press(
        &mut state,
        KeyCode::Char('x'),
        Instant::now() - Duration::from_secs(10),
        &mut out,
    );
    state.show(&mut out, "Pick? ", true).unwrap();
    let shown = state.saved.as_ref().unwrap().shown;
    finish_draft(state, shown + Duration::from_millis(600), "y", "xy");
}

#[test]
fn a_key_in_flight_holds_the_field_for_the_full_interval_after_display() {
    let (mut state, shown) = question("");
    let at = shown - Duration::from_secs(1);
    press(&mut state, KeyCode::Char('x'), at, &mut Vec::new());
    finish_draft(state, shown + Duration::from_millis(1400), "1", "x1");
}

#[test]
fn an_idle_empty_question_keeps_its_regular_keys_and_delay() {
    let (mut state, shown) = question("");
    let mut out = Vec::new();
    let early = shown + Duration::from_millis(100);
    press(&mut state, KeyCode::Left, early, &mut out);
    let at = shown + ANSWER_DELAY;
    press(&mut state, KeyCode::Char('y'), at, &mut out);
    let sent = press(&mut state, KeyCode::Enter, at + ANSWER_DELAY, &mut out);
    assert!(matches!(sent, Some(Input::Submit(s)) if s.text == "y"));
    assert!(!state.dismiss(&mut out).unwrap());

    let (mut state, shown) = question("");
    let sent = press(
        &mut state,
        KeyCode::Enter,
        shown + Duration::from_millis(100),
        &mut out,
    );
    assert!(matches!(sent, Some(Input::Submit(s)) if s.text.is_empty()));
}

#[test]
fn erasing_an_answer_never_reaches_the_draft() {
    use KeyCode::{Backspace, Char, Delete};
    let back = KeyEvent::new(Backspace, KeyModifiers::NONE);
    let ctrl = |c| KeyEvent::new(Char(c), KeyModifiers::CONTROL);
    let delete = KeyEvent::new(Delete, KeyModifiers::NONE);
    for (typed, event, count) in [
        (true, back, 10),
        (true, ctrl('u'), 2),
        (true, ctrl('w'), 2),
        (false, back, 2),
        (false, ctrl('u'), 2),
        (false, ctrl('w'), 2),
        (false, delete, 2),
    ] {
        let (mut state, shown) = question("abc def");
        // Delete would find a character to its right at the start of the draft.
        state.saved.as_mut().unwrap().draft.text.set_cursor(3);
        let mut at = shown + Duration::from_millis(1500);
        if typed {
            press(&mut state, Char('x'), at, &mut Vec::new());
            assert_eq!(state.field.text.text(), "x");
        }
        for _ in 0..count {
            at += Duration::from_millis(30);
            key(&mut state, event, at);
        }
        assert!(state.field.text.is_empty());
        let saved = state.saved.as_ref().unwrap();
        assert_eq!(saved.draft.text.text(), "abc def");
        assert!(state.hint_deadline().is_none());
        finish_draft(state, at + Duration::from_millis(600), "y", "abcy def");
    }
}

#[test]
fn an_answer_after_repeated_erasing_is_asked_again() {
    for count in [2, 5] {
        let mut state = State::default();
        let mut out = Vec::new();
        let typed = Instant::now() - Duration::from_secs(10);
        for c in "не надо, нет".chars() {
            press(&mut state, KeyCode::Char(c), typed, &mut out);
        }
        state.show(&mut out, "Pick? ", true).unwrap();
        let saved = state.saved.as_ref().unwrap();
        assert!(!saved.after_text);
        let mut at = saved.shown + Duration::from_secs(2);
        for _ in 0..count {
            at += Duration::from_millis(30);
            press(&mut state, KeyCode::Backspace, at, &mut out);
        }
        at += Duration::from_millis(1500);
        for c in "да".chars() {
            press(&mut state, KeyCode::Char(c), at, &mut out);
            at += Duration::from_millis(90);
        }
        let sent = press(&mut state, KeyCode::Enter, at + ANSWER_DELAY, &mut out);
        assert!(matches!(sent, Some(Input::Submit(s)) if s.text == "да"));
        // The consumer asks to repeat an answer that follows other typing.
        assert!(state.dismiss(&mut out).unwrap());
        assert_eq!(state.field.text.text(), "не надо, нет");
    }
}

#[test]
fn keys_after_ctrl_d_or_a_late_enter_leave_the_draft_alone() {
    let back = KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE);
    for first in [
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ] {
        let (mut state, shown) = question("draft");
        let typed = shown + Duration::from_millis(100);
        press(&mut state, KeyCode::Char('x'), typed, &mut Vec::new());
        let at = shown + Duration::from_secs(5);
        key(&mut state, first, at);
        for ms in [500, 1000] {
            key(&mut state, back, at + Duration::from_millis(ms));
        }
        state.dismiss(&mut Vec::new()).unwrap();
        assert_eq!(state.field.text.text(), "draftx");
    }
}

#[test]
fn corrections_of_new_draft_text_still_reach_the_draft() {
    let (mut state, shown) = question("draft");
    let mut out = Vec::new();
    let at = shown + Duration::from_secs(2);
    press(&mut state, KeyCode::Backspace, at, &mut out);
    for (code, ms) in [(KeyCode::Char('x'), 600), (KeyCode::Backspace, 900)] {
        press(&mut state, code, at + Duration::from_millis(ms), &mut out);
    }
    finish_draft(state, at + Duration::from_millis(1500), "y", "drafty");
}

#[test]
fn a_late_enter_repeats_the_notice() {
    let hint = text::DRAFT_CONTINUED.trim();
    for timer in [true, false] {
        let (mut state, shown) = question("");
        let mut out = Vec::new();
        let typed = shown + Duration::from_millis(100);
        press(&mut state, KeyCode::Char('x'), typed, &mut out);
        if timer {
            state
                .hint_if_due(typed + Duration::from_millis(1500), &mut out)
                .unwrap();
            assert!(String::from_utf8_lossy(&out).contains(hint));
            out.clear();
        }
        let enter = shown + Duration::from_secs(5);
        assert!(press(&mut state, KeyCode::Enter, enter, &mut out).is_none());
        assert_eq!(String::from_utf8_lossy(&out).matches(hint).count(), 1);
        assert!(state.hint_deadline().is_none());
        let answer = enter + Duration::from_millis(1500);
        let sent = press(&mut state, KeyCode::Enter, answer, &mut out);
        assert!(matches!(sent, Some(Input::Submit(s)) if s.text.is_empty()));
        assert!(state.dismiss(&mut out).unwrap());
        assert_eq!(state.field.text.text(), "x");
    }
}

#[test]
fn enter_in_flight_schedules_the_draft_notice() {
    for ms in [30, 10, 0] {
        // Leave a gap so Enter is separate from the last character of the draft.
        let typed = Instant::now() - Duration::from_millis(200);
        let (mut state, shown) = question_with_draft_at("draft", typed);
        let mut out = Vec::new();
        let enter = shown - Duration::from_millis(ms);
        assert!(press(&mut state, KeyCode::Enter, enter, &mut out).is_none());
        assert!(out.is_empty());
        let due = shown + Duration::from_millis(1500);
        assert_eq!(state.hint_deadline(), Some(due));
        state.hint_if_due(due, &mut out).unwrap();
        assert!(String::from_utf8_lossy(&out).contains("Текст остался в черновике"));
        assert!(state.hint_deadline().is_none());
        assert!(state.dismiss(&mut out).unwrap());
        assert_eq!(state.field.text.text(), "draft");
    }
}

#[test]
fn enter_in_flight_leaves_the_empty_question_quiet() {
    let (mut state, shown) = question("");
    let mut out = Vec::new();
    assert!(press(&mut state, KeyCode::Enter, shown - ANSWER_DELAY, &mut out).is_none());
    assert!(state.hint_deadline().is_none());
    assert!(out.is_empty());
    finish_draft(state, shown + Duration::from_millis(1499), "y", "y");
}

#[test]
fn enter_after_erasing_early_text_explains_how_to_answer() {
    let (mut state, shown) = question("");
    let mut out = Vec::new();
    let at = shown + Duration::from_millis(100);
    press(&mut state, KeyCode::Char('n'), at, &mut out);
    press(&mut state, KeyCode::Backspace, at + ANSWER_DELAY, &mut out);
    assert!(state.hint_deadline().is_none());
    out.clear();
    let enter = shown + Duration::from_secs(5);
    assert!(press(&mut state, KeyCode::Enter, enter, &mut out).is_none());
    let notice = String::from_utf8(out).unwrap();
    assert!(notice.contains("Поле ответа пусто. Подождите около двух секунд и повторите ввод."));
    assert!(!notice.contains("черновике"));
    assert!(notice.ends_with("Pick? "));
    assert!(state.hint_deadline().is_none());
    finish_draft(state, enter + Duration::from_millis(1499), "y", "y");
}
