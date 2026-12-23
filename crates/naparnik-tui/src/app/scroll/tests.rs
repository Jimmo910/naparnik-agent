use std::time::{Duration, Instant};

use crossterm::event::{MouseEvent, MouseEventKind};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{ApprovalKind, Decision, Event, Op, Risk, ToolKind};
use ratatui::{Terminal, backend::TestBackend};

use super::*;
use crate::app::{ANSWER_DELAY, AppInput, AppOptions, draw};

const HEIGHT: u16 = 12;

fn app(width: u16) -> App {
    let mut app = App::new(AppOptions {
        width,
        height: HEIGHT,
        no_color: true,
        mode: PermissionMode::Ask,
        trusted: true,
    });
    app.set_adaptive_screen(true);
    let rows: Vec<String> = (0..40).map(|n| format!("row-{n:02}")).collect();
    app.append_transcript_text(&rows.join("\n"));
    app
}

fn screen(app: &mut App) -> Vec<String> {
    app.prepare_transcript();
    let (width, height) = (app.width(), app.height());
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| draw(app, frame)).unwrap();
    let cells = terminal.backend().buffer().content();
    cells
        .chunks(usize::from(width))
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .map(|row| row.trim_end().to_owned())
        .collect()
}

fn top(app: &mut App) -> String {
    screen(app)[0].clone()
}

fn shows(app: &mut App, what: &str) -> bool {
    screen(app).iter().any(|row| row.contains(what))
}

fn wheel(app: &mut App, down: bool, notches: usize) {
    for _ in 0..notches {
        let kind = if down {
            MouseEventKind::ScrollDown
        } else {
            MouseEventKind::ScrollUp
        };
        let event = MouseEvent {
            kind,
            column: 3,
            row: 3,
            modifiers: KeyModifiers::NONE,
        };
        assert!(
            app.handle(AppInput::Mouse(event, Instant::now()))
                .is_empty()
        );
    }
}

fn key(app: &mut App, code: KeyCode, modifiers: KeyModifiers, at: Instant) -> Vec<AppEffect> {
    app.handle(AppInput::Key(KeyEvent::new(code, modifiers), at))
}

fn engine(app: &mut App, event: Event) {
    app.handle(AppInput::Engine(event));
}

fn delta(app: &mut App, text: &str) {
    engine(app, Event::TextDelta { text: text.into() });
}

#[test]
fn the_wheel_moves_three_rows_and_stops_at_both_ends() {
    for width in [80, 40] {
        let mut app = app(width);
        app.input.set_text("draft");
        assert_eq!(top(&mut app), "row-31");
        assert!(!shows(&mut app, "Ctrl+End"));
        wheel(&mut app, true, 2);
        assert_eq!(top(&mut app), "row-31");
        wheel(&mut app, false, 1);
        assert_eq!(top(&mut app), "row-28");
        assert!(shows(&mut app, text::SCROLLED), "{width}");
        wheel(&mut app, false, 30);
        assert_eq!(top(&mut app), "row-00");
        wheel(&mut app, true, 1);
        assert_eq!(top(&mut app), "row-03");
        wheel(&mut app, true, 30);
        assert_eq!(top(&mut app), "row-31");
        assert!(!shows(&mut app, "Ctrl+End"));
        assert_eq!(app.input.text(), "draft");
    }
}

#[test]
fn every_key_scrolls_the_dialogue_and_not_the_input_history() {
    let mut app = app(60);
    app.input.set_history(vec!["sent before".into()]);
    let (none, shift, ctrl) = (
        KeyModifiers::NONE,
        KeyModifiers::SHIFT,
        KeyModifiers::CONTROL,
    );
    let mut at = Instant::now();
    for (code, modifiers, want) in [
        (KeyCode::PageUp, none, "row-22"),
        (KeyCode::Up, shift, "row-21"),
        (KeyCode::Down, shift, "row-22"),
        (KeyCode::PageDown, none, "row-31"),
        (KeyCode::Home, ctrl, "row-00"),
        (KeyCode::Up, shift, "row-00"),
        (KeyCode::PageDown, none, "row-09"),
        (KeyCode::End, ctrl, "row-31"),
        (KeyCode::Down, shift, "row-31"),
    ] {
        // As fast as a held key can come: still no key of the input field.
        at += Duration::from_millis(1);
        assert!(key(&mut app, code, modifiers, at).is_empty());
        assert_eq!(top(&mut app), want, "{code:?}");
        assert!(app.input.is_empty(), "{code:?}");
    }
}

#[test]
fn a_popup_and_the_resume_list_stay_as_they_are() {
    let mut app = app(60);
    app.input.set_text("/");
    assert!(app.input.is_popup_open());
    let before = screen(&mut app);
    let popup = before.iter().position(|row| row.contains("/help")).unwrap();
    wheel(&mut app, false, 2);
    key(&mut app, KeyCode::Up, KeyModifiers::SHIFT, Instant::now());
    let after = screen(&mut app);
    assert_ne!(before[0], after[0]);
    assert_eq!(before[popup..], after[popup..]);
    app.input.clear();

    let entry = |n: usize| crate::host::ResumeEntry {
        session_id: format!("s{n}"),
        path: "/x".into(),
        label: format!("session {n}"),
        search: String::new(),
    };
    let entries = vec![entry(1), entry(2)];
    app.handle(AppInput::Host(crate::host::HostReply::ResumeList(entries)));
    wheel(&mut app, true, 1);
    let ctrl = KeyModifiers::CONTROL;
    key(&mut app, KeyCode::Home, ctrl, Instant::now());
    assert_eq!(top(&mut app), "row-00");
    assert_eq!(app.resume.as_ref().unwrap().selected, 0);
}

#[test]
fn the_position_holds_during_a_stream_with_a_running_agent_and_the_marker_names_new_text() {
    let mut app = app(50);
    engine(&mut app, Event::TurnStarted);
    engine(
        &mut app,
        Event::ToolCallStarted {
            call_id: "c1".into(),
            name: "run_agent".into(),
            summary: "research".into(),
            kind: ToolKind::Client,
        },
    );
    delta(&mut app, "first paragraph\n\n");
    wheel(&mut app, false, 4);
    let held = top(&mut app);
    assert!(held.starts_with("row-"), "{held}");
    assert!(shows(&mut app, text::SCROLLED));
    for n in 0..30 {
        delta(&mut app, &format!("paragraph {n}\n\n"));
        assert_eq!(top(&mut app), held);
    }
    assert!(shows(&mut app, text::SCROLLED_NEW));
    app.handle(AppInput::Resize(40, HEIGHT));
    assert_eq!(top(&mut app), held);
    assert!(shows(&mut app, text::SCROLLED_NEW));
    engine(
        &mut app,
        Event::TurnCompleted {
            last_message_uuid: None,
            denied_calls: 0,
            executed_calls: 0,
            stopped_by_user: false,
        },
    );
    assert_eq!(top(&mut app), held);
    let ctrl = KeyModifiers::CONTROL;
    key(&mut app, KeyCode::End, ctrl, Instant::now());
    assert!(!shows(&mut app, "Ctrl+End"));
    // Seen: scrolling up again starts without it.
    wheel(&mut app, false, 1);
    assert!(shows(&mut app, text::SCROLLED));
}

#[test]
fn sending_returns_to_the_end() {
    let mut app = app(50);
    wheel(&mut app, false, 5);
    app.input.set_text("question");
    let none = KeyModifiers::NONE;
    let fx = key(&mut app, KeyCode::Enter, none, Instant::now());
    assert!(matches!(
        fx.last(),
        Some(AppEffect::SendOp(Op::UserInput { .. }))
    ));
    assert!(shows(&mut app, "› question"));
    assert!(!shows(&mut app, "Ctrl+End"));
}

fn ask(app: &mut App, kind: ApprovalKind, summary: String) {
    app.handle(AppInput::Resize(60, 30));
    engine(app, Event::TurnStarted);
    engine(
        app,
        Event::ApprovalRequested {
            request_id: 7,
            call_id: None,
            kind,
            summary,
            risk: Some(Risk::Execute),
            reason: None,
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: None,
        },
    );
    screen(app);
}

#[test]
fn in_a_dialog_the_wheel_scrolls_its_long_text_and_never_answers() {
    let mut app = app(60);
    let lines: Vec<String> = (0..30).map(|n| format!("echo cmd-{n:02}")).collect();
    ask(&mut app, ApprovalKind::Unsandboxed, lines.join("\n"));
    let behind = top(&mut app);
    let mut seen = 0;
    for _ in 0..30 {
        let now = screen(&mut app);
        while now
            .iter()
            .any(|row| row.contains(&format!("cmd-{seen:02}")))
        {
            seen += 1;
        }
        wheel(&mut app, true, 1);
    }
    // No line was jumped over, so the whole command counts as read.
    assert_eq!(seen, 30);
    assert!(app.approval.as_ref().unwrap().on_screen.get());
    wheel(&mut app, false, 30);
    assert!(app.approval.as_ref().unwrap().selected.is_none());
    assert_eq!(top(&mut app), behind);
}

#[test]
fn behind_a_short_dialog_the_dialogue_scrolls_and_the_answer_is_still_the_keys() {
    let mut app = app(60);
    ask(&mut app, ApprovalKind::Tool, "echo ok".into());
    let tail = top(&mut app);
    let shown = Instant::now();
    app.handle(AppInput::Tick(shown));
    wheel(&mut app, false, 2);
    assert_ne!(top(&mut app), tail);
    let ctrl = KeyModifiers::CONTROL;
    let late = shown + ANSWER_DELAY * 2;
    assert!(key(&mut app, KeyCode::End, ctrl, late).is_empty());
    assert_eq!(top(&mut app), tail);
    assert!(app.approval.as_ref().unwrap().selected.is_none());
    let later = late + ANSWER_DELAY;
    key(&mut app, KeyCode::Char('n'), KeyModifiers::NONE, later);
    wheel(&mut app, false, 1);
    assert_eq!(
        app.handle(AppInput::Tick(later + ANSWER_DELAY)),
        [AppEffect::SendOp(Op::Approval {
            request_id: 7,
            decision: Decision::Deny { comment: None },
        })]
    );
}

#[test]
fn slash_mouse_switches_the_mouse_there_and_back() {
    let mut app = app(60);
    let mut at = Instant::now();
    for on in [false, true] {
        app.input.set_text("/mouse ");
        at += Duration::from_secs(1);
        let fx = key(&mut app, KeyCode::Enter, KeyModifiers::NONE, at);
        assert!(fx.contains(&AppEffect::Mouse(on)), "{fx:?}");
        assert_eq!(app.mouse(), on);
    }
}
