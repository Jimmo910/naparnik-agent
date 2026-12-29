//! A clock tick cannot turn an isolated answer into a burst of input.
use crate::app::{ANSWER_DELAY, ANSWER_GAP};
use crate::{App, AppEffect, AppInput, AppOptions, draw};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{ApprovalKind, Decision, Event, Op, Risk};
use ratatui::{Terminal, backend::TestBackend};
use std::time::{Duration, Instant};

fn app() -> App {
    let mut tui = App::new(AppOptions {
        width: 60,
        height: 25,
        no_color: true,
        mode: PermissionMode::Ask,
        trusted: false,
    });
    tui.set_adaptive_screen(true);
    tui
}

fn draw_screen(tui: &App) -> String {
    let mut term = Terminal::new(TestBackend::new(60, 25)).unwrap();
    term.draw(|f| draw(tui, f)).unwrap();
    term.backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

fn send(tui: &mut App, at: Instant, key: KeyCode) {
    let fx = tui.handle(AppInput::Key(KeyEvent::new(key, KeyModifiers::NONE), at));
    assert!(fx.is_empty());
}

const EARLY: Duration = Duration::from_millis(1);
const LATE: Duration = Duration::from_millis(101);
const TYPING: Duration = Duration::from_millis(40);
const LETTER: Duration = Duration::from_millis(200);

fn parent(tui: &mut App) {
    let request = Event::ApprovalRequested {
        request_id: 41,
        call_id: None,
        kind: ApprovalKind::Tool,
        summary: "parent-question".to_owned(),
        risk: Some(Risk::Edit),
        reason: None,
        preview: None,
        agent: None,
        reads_outside: Vec::new(),
        always: Some("edit_file".into()),
    };
    assert!(tui.handle(AppInput::Engine(request)).is_empty());
    let screen = draw_screen(tui);
    assert!(screen.contains("parent-question"));
}

fn press(tui: &mut App, shown: Instant, key: KeyCode) -> Instant {
    assert!(tui.handle(AppInput::Tick(shown)).is_empty());
    let at = shown + ANSWER_DELAY + EARLY;
    send(tui, at, key);
    at
}

fn parent_choice(key: char, decision: Decision) {
    let mut tui = app();
    parent(&mut tui);
    let at = press(&mut tui, Instant::now(), KeyCode::Char(key));
    for gap in [EARLY, ANSWER_GAP, LATE, LETTER - EARLY] {
        assert!(tui.handle(AppInput::Tick(at + gap)).is_empty());
    }
    assert_eq!(
        tui.handle(AppInput::Tick(at + LETTER)),
        [AppEffect::SendOp(Op::Approval {
            request_id: 41,
            decision
        })]
    );
    assert!(tui.handle(AppInput::Tick(at + LATE * 2)).is_empty());
    assert!(!draw_screen(&tui).contains("parent-question"));
}

#[test]
fn holding_backspace_in_a_comment_deletes_one_character_per_press() {
    let mut tui = app();
    parent(&mut tui);
    let mut at = press(&mut tui, Instant::now(), KeyCode::Tab) + LATE;
    assert!(tui.handle(AppInput::Paste("abc".into())).is_empty());
    for expected in ["ab", "a", ""] {
        send(&mut tui, at, KeyCode::Backspace);
        let prompt = tui.approval.as_ref().unwrap();
        assert_eq!(prompt.comment.as_deref(), Some(expected));
        at += Duration::from_millis(30);
    }
    assert!(tui.handle(AppInput::Tick(at + LATE)).is_empty());
}

#[test]
fn a_comment_keeps_the_line_break_after_a_delayed_last_character() {
    for ms in [60, 500, 600] {
        let mut tui = app();
        parent(&mut tui);
        let at = press(&mut tui, Instant::now(), KeyCode::Tab) + LATE;
        let stall = Duration::from_millis(ms);
        send(&mut tui, at, KeyCode::Char('a'));
        assert!(tui.handle(AppInput::Tick(at)).is_empty());
        send(&mut tui, at + EARLY, KeyCode::Char('b'));
        assert!(tui.handle(AppInput::Tick(at + TYPING)).is_empty());
        send(&mut tui, at + stall, KeyCode::Char('c'));
        assert!(tui.handle(AppInput::Tick(at + stall + TYPING)).is_empty());
        let end = at + stall * 2;
        send(&mut tui, end, KeyCode::Enter);
        assert!(tui.handle(AppInput::Tick(end + TYPING)).is_empty());
        let prompt = tui.approval.as_ref().unwrap();
        assert_eq!(prompt.comment.as_deref(), Some("abc\n"));
        send(&mut tui, end + ANSWER_DELAY, KeyCode::Enter);
        assert!(
            tui.handle(AppInput::Tick(end + ANSWER_DELAY + LATE))
                .is_empty()
        );
        assert_eq!(
            tui.approval.as_ref().unwrap().comment.as_deref(),
            Some("abc\n\n")
        );
        assert!(draw_screen(&tui).contains(crate::text::COMMENT_RETYPE));
    }
}

#[test]
fn early_tick_preserves_one_parent_allow() {
    parent_choice('y', Decision::Allow);
}

#[test]
fn early_tick_preserves_one_parent_deny() {
    parent_choice('n', Decision::Deny { comment: None });
}

#[test]
fn a_paste_typed_one_key_at_a_time_cannot_answer_a_question() {
    for ms in [8, 10, 25] {
        let gap = Duration::from_millis(ms);
        for (first, second) in [('y', 'n'), ('н', 'ф'), ('a', 'y'), ('ф', 'н'), ('x', 'y')] {
            let mut tui = app();
            parent(&mut tui);
            let at = press(&mut tui, Instant::now(), KeyCode::Char(first));
            assert!(tui.handle(AppInput::Tick(at + gap)).is_empty());
            send(&mut tui, at + gap, KeyCode::Char(second));
            assert!(tui.handle(AppInput::Tick(at + gap + LETTER)).is_empty());
            assert!(draw_screen(&tui).contains("parent-question"));
        }
    }
}

#[test]
fn line_endings_return_a_pending_choice_to_the_prompt() {
    for end in [
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL),
    ] {
        let mut tui = app();
        parent(&mut tui);
        let at = press(&mut tui, Instant::now(), KeyCode::Char('y'));
        assert!(tui.handle(AppInput::Tick(at + ANSWER_GAP)).is_empty());
        assert!(tui.handle(AppInput::Key(end, at + TYPING)).is_empty());
        assert!(tui.handle(AppInput::Tick(at + ANSWER_DELAY)).is_empty());
        assert!(draw_screen(&tui).contains(crate::text::TEXT_REFUSED));
    }
}

#[test]
fn successive_line_breaks_stay_in_the_open_comment() {
    let mut tui = app();
    parent(&mut tui);
    let at = press(&mut tui, Instant::now(), KeyCode::Tab) + LATE;
    send(&mut tui, at, KeyCode::Char('a'));
    send(&mut tui, at + TYPING, KeyCode::Enter);
    assert!(
        tui.handle(AppInput::Tick(at + TYPING + ANSWER_GAP))
            .is_empty()
    );
    send(&mut tui, at + TYPING * 2, KeyCode::Enter);
    assert!(tui.handle(AppInput::Tick(at + ANSWER_DELAY)).is_empty());
    let prompt = tui.approval.as_ref().unwrap();
    assert_eq!(prompt.comment.as_deref(), Some("a\n\n"));
    assert!(draw_screen(&tui).contains(crate::text::COMMENT_WAIT));
}

#[test]
fn a_typed_comment_waits_for_a_separate_enter_after_half_a_second() {
    for delay in [ANSWER_DELAY - EARLY, ANSWER_DELAY] {
        let mut tui = app();
        parent(&mut tui);
        let at = press(&mut tui, Instant::now(), KeyCode::Tab) + LATE;
        send(&mut tui, at, KeyCode::Char('a'));
        assert!(tui.handle(AppInput::Tick(at + LATE)).is_empty());
        send(&mut tui, at + delay, KeyCode::Enter);
        let fx = tui.handle(AppInput::Tick(at + delay + ANSWER_GAP));
        if delay < ANSWER_DELAY {
            assert!(fx.is_empty());
            assert_eq!(
                tui.approval.as_ref().unwrap().comment.as_deref(),
                Some("a\n")
            );
        } else {
            assert_eq!(
                fx,
                [AppEffect::SendOp(Op::Approval {
                    request_id: 41,
                    decision: Decision::Deny {
                        comment: Some("a".into())
                    }
                })]
            );
        }
    }
}

#[test]
fn only_a_waiting_enter_contributes_a_line_break() {
    for (first, expected) in [(KeyCode::Esc, "a\n"), (KeyCode::Enter, "a\n\n")] {
        let mut tui = app();
        parent(&mut tui);
        let at = press(&mut tui, Instant::now(), KeyCode::Tab) + LATE;
        send(&mut tui, at, KeyCode::Char('a'));
        send(&mut tui, at + ANSWER_DELAY, first);
        send(&mut tui, at + ANSWER_DELAY + TYPING, KeyCode::Enter);
        assert!(tui.handle(AppInput::Tick(at + ANSWER_DELAY * 2)).is_empty());
        assert_eq!(
            tui.approval.as_ref().unwrap().comment.as_deref(),
            Some(expected)
        );
    }
}

#[test]
fn clearing_a_comment_starts_fresh() {
    let mut tui = app();
    parent(&mut tui);
    let at = press(&mut tui, Instant::now(), KeyCode::Tab) + LATE;
    send(&mut tui, at, KeyCode::Char('a'));
    send(&mut tui, at, KeyCode::Char('b'));
    send(&mut tui, at + ANSWER_DELAY, KeyCode::Enter);
    assert!(
        tui.handle(AppInput::Tick(at + ANSWER_DELAY + LATE))
            .is_empty()
    );
    assert!(draw_screen(&tui).contains(crate::text::COMMENT_RETYPE));
    for i in 1..=3 {
        send(
            &mut tui,
            at + ANSWER_DELAY * 2 + TYPING * i,
            KeyCode::Backspace,
        );
    }
    assert!(!draw_screen(&tui).contains(crate::text::COMMENT_RETYPE));
    send(&mut tui, at + ANSWER_DELAY * 3, KeyCode::Char('c'));
    send(&mut tui, at + ANSWER_DELAY * 4, KeyCode::Enter);
    assert_eq!(
        tui.handle(AppInput::Tick(at + ANSWER_DELAY * 4 + ANSWER_GAP)),
        [AppEffect::SendOp(Op::Approval {
            request_id: 41,
            decision: Decision::Deny {
                comment: Some("c".into())
            },
        })]
    );
}

#[test]
fn a_marked_paste_cancels_an_answer_even_without_a_pass_timestamp() {
    let mut tui = app();
    parent(&mut tui);
    let at = press(&mut tui, Instant::now(), KeyCode::Char('y'));
    assert!(tui.handle(AppInput::Paste("es\n".into())).is_empty());
    assert!(tui.handle(AppInput::Tick(at + ANSWER_DELAY)).is_empty());
    assert!(tui.approval.is_some());
}

#[test]
fn a_stalled_tail_of_a_burst_does_not_answer() {
    for ms in [60, 500, 600] {
        let mut tui = app();
        parent(&mut tui);
        let at = press(&mut tui, Instant::now(), KeyCode::Char('x'));
        send(&mut tui, at + EARLY, KeyCode::Char('x'));
        let tail = at + Duration::from_millis(ms);
        send(&mut tui, tail, KeyCode::Char('y'));
        assert!(tui.handle(AppInput::Tick(tail + LETTER)).is_empty());
        assert!(tui.approval.is_some());
        send(&mut tui, tail + ANSWER_DELAY, KeyCode::Char('y'));
        assert!(
            !tui.handle(AppInput::Tick(tail + ANSWER_DELAY + LETTER))
                .is_empty()
        );
    }
}

#[test]
fn text_after_an_answer_key_stays_in_the_question() {
    for gap in [ANSWER_GAP, TYPING, LETTER - EARLY] {
        let mut tui = app();
        parent(&mut tui);
        let at = press(&mut tui, Instant::now(), KeyCode::Char('y'));
        assert!(tui.handle(AppInput::Tick(at + gap - EARLY)).is_empty());
        send(&mut tui, at + gap, KeyCode::Char('e'));
        send(&mut tui, at + gap + TYPING, KeyCode::Char('s'));
        assert!(tui.handle(AppInput::Tick(at + ANSWER_DELAY)).is_empty());
        assert!(draw_screen(&tui).contains(crate::text::TEXT_REFUSED));
        assert!(tui.input.is_empty());
    }
}

#[test]
fn work_between_two_parts_of_a_paste_cannot_release_an_answer() {
    let mut tui = app();
    parent(&mut tui);
    let at = press(&mut tui, Instant::now(), KeyCode::Char('y'));
    tui.exclude_input_work(LETTER);
    assert!(tui.handle(AppInput::Tick(at + LETTER)).is_empty());
    send(&mut tui, at + LETTER, KeyCode::Enter);
    assert!(tui.handle(AppInput::Tick(at + LETTER * 2)).is_empty());
    assert!(draw_screen(&tui).contains("parent-question"));
}

#[test]
fn a_clipped_frame_cannot_release_a_queued_answer() {
    let mut tui = app();
    parent(&mut tui);
    let shown = Instant::now();
    let at = press(&mut tui, shown, KeyCode::Char('y'));
    let mut tiny = Terminal::new(TestBackend::new(20, 4)).unwrap();
    tiny.draw(|frame| draw(&tui, frame)).unwrap();
    assert!(tui.handle(AppInput::Tick(at + LATE)).is_empty());
    draw_screen(&tui);
    assert!(tui.handle(AppInput::Tick(at + LATE * 2)).is_empty());
    assert!(draw_screen(&tui).contains("parent-question"));
}

#[test]
fn a_second_press_cancels_the_answer_even_after_a_tick() {
    for tick in [false, true] {
        for second in [KeyCode::PageDown, KeyCode::Char('n')] {
            let mut tui = app();
            parent(&mut tui);
            let shown = Instant::now();
            let at = press(&mut tui, shown, KeyCode::Char('y'));
            if tick {
                assert!(tui.handle(AppInput::Tick(at + EARLY)).is_empty());
            }
            send(&mut tui, at + EARLY * 2, second);
            assert!(tui.handle(AppInput::Tick(at + ANSWER_DELAY)).is_empty());
            assert!(draw_screen(&tui).contains("parent-question"));
        }
    }
}
