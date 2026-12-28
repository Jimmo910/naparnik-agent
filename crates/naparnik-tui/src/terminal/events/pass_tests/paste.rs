use super::*;
use crate::app::{ANSWER_DELAY, dialog_lines};
use crate::host::{FileReply, FileRequest, HostReply, HostRequest};
use naparnik_core::protocol::{ApprovalKind, Event};
use ratatui::{Terminal, backend::TestBackend};

fn screen(app: &App) -> String {
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|frame| crate::draw(app, frame)).unwrap();
    term.backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

fn inspection(path: &str) -> AppEffect {
    AppEffect::Host(HostRequest::FilesForMessage(FileRequest::Inspect(
        path.into(),
    )))
}

fn show_offer(app: &mut App, path: &str, at: Instant) {
    let reply = FileReply::Inspected {
        paste: path.into(),
        name: Some("my scan.pdf".into()),
    };
    let reply = AppInput::Host(HostReply::FilesForMessage(reply));
    assert!(app.handle(reply).is_empty());
    assert!(app.handle(AppInput::Tick(at)).is_empty());
    let lines = dialog_lines(app, 80, 24);
    assert_eq!(
        lines[0].to_string(),
        "Прикрепить файл my scan.pdf к вопросу?"
    );
    assert!(app.input.history().is_empty());
}

#[test]
fn a_separate_enter_checks_the_whole_path_from_the_keyboard() {
    for path in [
        r"C:\docs\scan.pdf",
        r#""D:\my docs\my scan.pdf""#,
        r"C:\my docs\my scan.pdf",
        r"\\disk.invalid\docs\scan.pdf",
        r"/docs/my\ scan.pdf ",
        "'/docs/my scan.pdf' ",
        "\"/docs/my scan.pdf\"",
        r"~/docs/my\ scan.pdf",
        "file:///docs/my%20scan.pdf",
    ] {
        let mut ui = app();
        let at = Instant::now();
        assert!(apply(&mut ui, pass(at, keys(path))).is_empty());
        let enter = at + ANSWER_DELAY;
        let fx = apply(&mut ui, pass(enter, keys("\n")));
        assert_eq!(fx, [inspection(path)], "{path}");
        show_offer(&mut ui, path, enter);
        assert!(apply(&mut ui, pass(enter + ANSWER_DELAY, [key(KeyCode::Esc)])).is_empty());
        assert_eq!(ui.input.expanded_text(), path);
        let fx = apply(&mut ui, pass(enter + ANSWER_DELAY * 2, keys("\n")));
        assert!(fx.contains(&AppEffect::SendOp(Op::UserInput { text: path.into() })));
    }
}

#[test]
fn a_marked_path_waits_for_inspection_and_a_separate_choice() {
    let path = r#""C:\docs\my scan.pdf""#;
    let mut ui = app();
    let at = Instant::now();
    let paste = TermEvent::Paste(path.into());
    assert_eq!(apply(&mut ui, pass(at, [paste])), [inspection(path)]);
    let enter = at + ANSWER_DELAY;
    assert!(apply(&mut ui, pass(enter, keys("\n"))).is_empty());
    show_offer(&mut ui, path, enter);
    let later = enter + ANSWER_DELAY;
    let choices = [key(KeyCode::Left), key(KeyCode::Enter)];
    assert!(apply(&mut ui, pass(later, choices)).is_empty());
    assert!(ui.handle(AppInput::Tick(later + ANSWER_DELAY)).is_empty());
    assert!(ui.dialog_open());
    assert!(ui.input.history().is_empty());
}

#[test]
fn a_joined_enter_explains_the_line_break_and_waits_for_a_separate_press() {
    for line in ["/exit", "!echo ok", "hello"] {
        let mut ui = app();
        let at = Instant::now();
        let draft = format!("{line}\n");
        assert!(apply(&mut ui, pass(at, keys(&draft))).is_empty());
        assert_eq!(ui.input.text(), draft);
        assert!(screen(&ui).contains("Нажмите Enter отдельно"));
        let later = at + ANSWER_DELAY * 2;
        let hint = apply(&mut ui, pass(later, keys("\n")));
        assert!(format!("{hint:?}").contains("полсекунды"));
        assert!(!screen(&ui).contains("Нажмите Enter отдельно"));
        assert_eq!(ui.input.text(), draft);
        assert!(ui.input.history().is_empty());
    }
}

#[test]
fn a_short_paste_shows_the_refusal_below_the_open_permission_question() {
    for end in [
        key(KeyCode::Enter),
        TermEvent::Key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)),
    ] {
        let mut ui = app();
        let question = Event::ApprovalRequested {
            request_id: 42,
            call_id: None,
            kind: ApprovalKind::Tool,
            summary: "edit".into(),
            risk: None,
            reason: None,
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: None,
        };
        ui.handle(AppInput::Engine(question));
        let shown = Instant::now();
        screen(&ui);
        ui.handle(AppInput::Tick(shown));
        let at = shown + ANSWER_DELAY;
        assert!(apply(&mut ui, pass(at, [key(KeyCode::Char('y')), end])).is_empty());
        assert!(ui.handle(AppInput::Tick(at + ANSWER_DELAY)).is_empty());
        assert!(screen(&ui).contains(crate::text::TEXT_REFUSED));
        assert!(apply(&mut ui, pass(at + ANSWER_DELAY * 2, keys("\n"))).is_empty());
        assert!(ui.handle(AppInput::Tick(at + ANSWER_DELAY * 3)).is_empty());
        assert!(ui.approval.is_some());
    }
}
