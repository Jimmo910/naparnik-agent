//! `/trust` inside the running screen.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{ApprovalKind, Event, Op, Risk};
use naparnik_tui::host::{HostReply, HostRequest};
use naparnik_tui::{App, AppEffect, AppInput, AppOptions, draw};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

struct Ui {
    app: App,
    at: Instant,
}

impl Ui {
    fn new(width: u16, height: u16) -> Self {
        let mut app = App::new(AppOptions {
            width,
            height,
            no_color: false,
            mode: PermissionMode::Ask,
            trusted: false,
        });
        app.set_adaptive_screen(true);
        let at = Instant::now();
        Self { app, at }
    }

    fn screen(&mut self) -> Vec<String> {
        self.app.prepare_transcript();
        let (width, height) = (self.app.width(), self.app.height());
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| draw(&self.app, f)).unwrap();
        let buf = terminal.backend().buffer();
        (0..height)
            .map(|y| (0..width).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .map(|row| row.trim_end().to_owned())
            .collect()
    }

    fn sees(&mut self, text: &str) -> bool {
        self.screen().iter().any(|row| row.contains(text))
    }

    fn key(&mut self, code: KeyCode) -> Vec<AppEffect> {
        self.screen();
        self.at += Duration::from_secs(1);
        let key = KeyEvent::new(code, KeyModifiers::NONE);
        let mut fx = self.app.handle(AppInput::Key(key, self.at));
        self.at += Duration::from_secs(1);
        fx.extend(self.app.handle(AppInput::Tick(self.at)));
        fx
    }

    fn ask(&mut self, question: &str, current: Option<bool>) {
        let question = question.to_owned();
        self.app
            .handle(AppInput::Host(HostReply::Trust { question, current }));
    }

    fn command(&mut self, text: &str) -> Vec<AppEffect> {
        self.app.handle(AppInput::Paste(text.to_owned()));
        let mut fx = self.key(KeyCode::Enter);
        // The first Enter may only take the completion.
        if self.app.input.text().starts_with("/trust") {
            fx.extend(self.key(KeyCode::Enter));
        }
        fx
    }
}

fn requests(fx: &[AppEffect]) -> Vec<&HostRequest> {
    fx.iter()
        .filter_map(|e| match e {
            AppEffect::Host(request) => Some(request),
            _ => None,
        })
        .collect()
}

#[test]
fn the_command_asks_for_the_question_and_the_arrows_answer_it() {
    let mut ui = Ui::new(60, 20);
    assert_eq!(
        requests(&ui.command("/trust")),
        [&HostRequest::TrustQuestion]
    );
    for (keys, wanted) in [
        (vec![KeyCode::Enter], vec![]),
        (vec![KeyCode::Up, KeyCode::Esc], vec![]),
        (
            vec![KeyCode::Up, KeyCode::Enter],
            vec![&HostRequest::TrustAnswer(false)],
        ),
        (
            vec![KeyCode::Down, KeyCode::Enter],
            vec![&HostRequest::TrustAnswer(true)],
        ),
    ] {
        ui.ask("Доверять настройкам?", Some(false));
        assert!(ui.sees("› Оставить как есть"));
        assert!(ui.sees("  Не доверять (сейчас)"));
        let fx: Vec<_> = keys.iter().flat_map(|k| ui.key(*k)).collect();
        assert_eq!(requests(&fx), wanted, "{keys:?}");
        assert!(!ui.sees("Доверять настройкам?") && !ui.sees("Оставить как есть"));
    }
}

/// The line break that begins a paste typed as keys is not the Enter of an answer.
#[test]
fn a_paste_that_begins_with_a_line_break_does_not_trust() {
    let mut ui = Ui::new(60, 20);
    ui.ask("Доверять настройкам?", None);
    ui.key(KeyCode::Down);
    assert!(ui.sees("› Да, доверять"));
    for code in [KeyCode::Enter, KeyCode::Char('y'), KeyCode::Enter] {
        let key = KeyEvent::new(code, KeyModifiers::NONE);
        ui.at += Duration::from_millis(1);
        let fx = ui.app.handle(AppInput::Key(key, ui.at));
        assert!(requests(&fx).is_empty(), "{code:?}");
    }
    ui.at += Duration::from_secs(1);
    let fx = ui.app.handle(AppInput::Tick(ui.at));
    assert!(requests(&fx).is_empty() && ui.sees("› Да, доверять"));
    assert!(requests(&ui.key(KeyCode::Enter)).is_empty());
    assert!(ui.sees("› Да, доверять"));
    assert_eq!(
        requests(&ui.key(KeyCode::Enter)),
        [&HostRequest::TrustAnswer(true)]
    );
}

#[test]
fn a_line_break_after_text_keeps_the_trust_question_open() {
    for gap in [40, 199] {
        let mut ui = Ui::new(60, 20);
        ui.ask("Доверять настройкам?", None);
        ui.key(KeyCode::Down);
        for code in [KeyCode::Char('x'), KeyCode::Enter] {
            ui.at += Duration::from_millis(gap);
            let key = KeyEvent::new(code, KeyModifiers::NONE);
            assert!(ui.app.handle(AppInput::Key(key, ui.at)).is_empty());
        }
        assert!(
            ui.app
                .handle(AppInput::Tick(ui.at + Duration::from_secs(1)))
                .is_empty()
        );
        assert!(ui.sees("Доверять настройкам?"));
    }
}

#[test]
fn a_lost_character_and_its_line_ending_keep_trust_open() {
    let mut ui = Ui::new(60, 20);
    ui.ask("Доверять настройкам?", None);
    assert!(ui.key(KeyCode::Down).is_empty());
    assert!(ui.app.handle(AppInput::LostKey(ui.at)).is_empty());
    ui.at += Duration::from_millis(80);
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    assert!(ui.app.handle(AppInput::Key(enter, ui.at)).is_empty());
    ui.at += Duration::from_secs(1);
    assert!(ui.app.handle(AppInput::Tick(ui.at)).is_empty());
    assert!(ui.sees("Доверять настройкам?"));
}

#[test]
fn tabs_and_repeated_line_breaks_in_text_leave_trust_open() {
    for gap in [40, 199] {
        for middle in [KeyCode::Enter, KeyCode::Tab] {
            let mut ui = Ui::new(60, 20);
            ui.ask("Доверять настройкам?", None);
            assert!(ui.key(KeyCode::Down).is_empty());
            for code in [KeyCode::Char('x'), middle, KeyCode::Enter] {
                ui.at += Duration::from_millis(gap);
                let key = KeyEvent::new(code, KeyModifiers::NONE);
                assert!(ui.app.handle(AppInput::Key(key, ui.at)).is_empty());
                let tick = AppInput::Tick(ui.at + Duration::from_millis(32));
                assert!(ui.app.handle(tick).is_empty());
            }
            assert!(ui.sees("Доверять настройкам?"));
            for code in [KeyCode::Down, KeyCode::Enter] {
                ui.at += Duration::from_millis(40);
                let key = KeyEvent::new(code, KeyModifiers::NONE);
                assert!(ui.app.handle(AppInput::Key(key, ui.at)).is_empty());
            }
            let fx = ui
                .app
                .handle(AppInput::Tick(ui.at + Duration::from_secs(1)));
            assert_eq!(requests(&fx), [&HostRequest::TrustAnswer(false)]);
        }
    }
}

#[test]
fn consecutive_line_breaks_leave_the_trust_question_open() {
    let mut ui = Ui::new(60, 20);
    ui.ask("Доверять настройкам?", None);
    ui.key(KeyCode::Down);
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    for _ in 0..2 {
        ui.at += Duration::from_millis(40);
        assert!(ui.app.handle(AppInput::Key(enter, ui.at)).is_empty());
    }
    assert!(
        ui.app
            .handle(AppInput::Tick(ui.at + Duration::from_secs(1)))
            .is_empty()
    );
    assert!(ui.sees("Доверять настройкам?"));
}

#[test]
fn the_text_forms_of_the_command_stay() {
    let mut ui = Ui::new(60, 20);
    for arg in ["yes", "no"] {
        let fx = ui.command(&format!("/trust {arg}"));
        assert_eq!(requests(&fx), [&HostRequest::Trust(arg.to_owned())]);
    }
}

#[test]
fn a_long_question_scrolls_in_a_narrow_window() {
    let mut ui = Ui::new(30, 12);
    let question: String = (1..=40).map(|n| format!("строка {n}.\n")).collect();
    ui.ask(&question, None);
    assert!(ui.sees("строка 1.") && !ui.sees("строка 40."));
    let (column, row, modifiers) = (0, 0, KeyModifiers::NONE);
    let kind = MouseEventKind::ScrollDown;
    let event = MouseEvent {
        kind,
        column,
        row,
        modifiers,
    };
    ui.app.handle(AppInput::Mouse(event, ui.at));
    assert!(!ui.sees("строка 1.") && ui.sees("строка 4."));
    for _ in 0..40 {
        assert!(ui.key(KeyCode::PageDown).is_empty());
    }
    assert!(ui.sees("строка 40.") && ui.sees("› Оставить как есть"));
}

#[test]
fn during_a_turn_an_approval_comes_first_and_its_keys_never_trust() {
    let mut ui = Ui::new(60, 24);
    ui.app.handle(AppInput::Engine(Event::TurnStarted));
    assert_eq!(
        requests(&ui.command("/trust")),
        [&HostRequest::TrustQuestion]
    );
    ui.ask("Доверять настройкам?", None);
    // "Да, доверять" is chosen when the approval arrives.
    ui.key(KeyCode::Down);
    assert!(ui.sees("› Да, доверять"));
    ui.app.handle(AppInput::Engine(Event::ApprovalRequested {
        request_id: 7,
        call_id: None,
        kind: ApprovalKind::Tool,
        summary: "dir".into(),
        risk: Some(Risk::Execute),
        reason: None,
        preview: None,
        agent: None,
        reads_outside: Vec::new(),
        always: None,
    }));
    assert!(ui.sees("Разрешить?") && !ui.sees("Доверять настройкам?"));
    ui.app.handle(AppInput::Tick(ui.at));
    let fx = ui.key(KeyCode::Char('y'));
    assert!(requests(&fx).is_empty());
    assert!(
        fx.iter()
            .any(|e| matches!(e, AppEffect::SendOp(Op::Approval { request_id: 7, .. })))
    );
    // The trust question is back; one more Enter leaves everything as it is.
    assert!(ui.sees("Доверять настройкам?") && ui.sees("› Оставить как есть"));
    assert!(requests(&ui.key(KeyCode::Enter)).is_empty());
    assert!(!ui.sees("Доверять настройкам?"));
}
