use super::*;
use crate::app::{ANSWER_DELAY, dialog_lines};
use crate::host::{FileReply, FileRequest, HostReply, HostRequest};
use naparnik_core::protocol::{ApprovalKind, Event};
use ratatui::{Terminal, backend::TestBackend};

fn inspected(ui: &mut App, path: &str, name: Option<&str>) -> Vec<AppEffect> {
    let reply = FileReply::Inspected {
        paste: path.into(),
        name: name.map(str::to_owned),
    };
    ui.handle(AppInput::Host(HostReply::FilesForMessage(reply)))
}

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
    assert!(inspected(app, path, Some("my scan.pdf")).is_empty());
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
        assert!(screen(&ui).contains("Проверьте текст и нажмите Enter"));
        let later = at + ANSWER_DELAY * 2;
        let hint = apply(&mut ui, pass(later, keys("\n")));
        assert!(format!("{hint:?}").contains("полсекунды"));
        assert!(!screen(&ui).contains("Проверьте текст и нажмите Enter"));
        assert_eq!(ui.input.text(), draft);
        assert!(ui.input.history().is_empty());
    }
}

fn permission_question(shown: Instant) -> App {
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
    screen(&ui);
    ui.handle(AppInput::Tick(shown));
    ui
}

#[test]
fn repeating_enter_has_no_text_to_refuse() {
    let shown = Instant::now();
    let mut ui = permission_question(shown);
    assert!(apply(&mut ui, pass(shown, keys("\n\n"))).is_empty());
    assert!(!screen(&ui).contains(crate::text::TEXT_REFUSED));
}

#[test]
fn a_short_paste_shows_the_refusal_below_the_open_permission_question() {
    for end in [
        key(KeyCode::Enter),
        TermEvent::Key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)),
    ] {
        let shown = Instant::now();
        let mut ui = permission_question(shown);
        let at = shown + ANSWER_DELAY;
        assert!(apply(&mut ui, pass(at, [key(KeyCode::Char('y')), end])).is_empty());
        assert!(ui.handle(AppInput::Tick(at + ANSWER_DELAY)).is_empty());
        assert!(screen(&ui).contains(crate::text::TEXT_REFUSED));
        assert!(apply(&mut ui, pass(at + ANSWER_DELAY * 2, keys("\n"))).is_empty());
        assert!(ui.handle(AppInput::Tick(at + ANSWER_DELAY * 3)).is_empty());
        assert!(ui.approval.is_some());
    }
}

#[test]
fn history_search_only_reports_line_breaks_inserted_into_the_draft() {
    let mut ui = app();
    ui.input.set_history(vec!["draft".into()]);
    let search = TermEvent::Key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    let events = [search].into_iter().chain(keys("draft\n"));
    assert!(apply(&mut ui, pass(Instant::now(), events)).is_empty());
    assert_eq!(ui.input.text(), "draft");
    assert!(!screen(&ui).contains("Enter добавил"));
}

#[test]
fn an_unsuccessful_check_waits_half_a_second_after_drawing_the_hint() {
    for path in [
        r"C:\nofile.png",
        r#""C:\private folder\scan.pdf""#,
        r"\\disk.invalid\docs\scan.pdf",
        "~/docs/scan.pdf",
        "file:///docs/scan.pdf",
        "/docs/scan.pdf",
        r"C:\Базы\Торговля выгрузи остатки в отчёт.xlsx",
        "~/project найди отчёт.docx",
        r"C:\data\in.csv преобразуй в out\b.xlsx",
    ] {
        let mut ui = app();
        ui.set_adaptive_screen(true);
        let at = Instant::now();
        assert!(apply(&mut ui, pass(at, keys(path))).is_empty());
        let enter = at + Duration::from_millis(50);
        assert_eq!(apply(&mut ui, pass(enter, keys("\n"))), [inspection(path)]);
        assert_eq!(ui.input.expanded_text(), path);
        assert!(screen(&ui).contains("Проверяю файл"));
        let hint = inspected(&mut ui, path, None);
        assert!(matches!(&hint[..], [AppEffect::InsertHistory(_)]));
        assert!(!format!("{hint:?}").contains(path));
        ui.prepare_transcript();
        let shown = screen(&ui);
        assert!(shown.contains("полсекунды"), "{shown}");
        let draw = enter + Duration::from_millis(40);
        InputWork::default().finish_frame(&mut ui, None, enter, draw);
        for ms in [60, 100, 539] {
            let early = enter + Duration::from_millis(ms);
            assert!(apply(&mut ui, pass(early, keys("\n"))).is_empty(), "{path}");
            assert_eq!(ui.input.expanded_text(), path);
            assert!(ui.input.history().is_empty());
        }
        let fx = apply(&mut ui, pass(draw + ANSWER_DELAY, keys("\n")));
        assert!(fx.contains(&AppEffect::SendOp(Op::UserInput { text: path.into() })));
    }
}

#[test]
fn a_checked_sentence_preserves_a_typed_mention() {
    let mut ui = app();
    let line = r"C:\docs @books:summary сделай отчёт.xlsx";
    let mut at = Instant::now();
    for event in keys(line) {
        at += Duration::from_millis(60);
        assert!(apply(&mut ui, pass(at, [event])).is_empty());
    }
    let enter = at + ANSWER_DELAY;
    assert_eq!(apply(&mut ui, pass(enter, keys("\n"))), [inspection(line)]);
    let note = inspected(&mut ui, line, None);
    assert!(format!("{note:?}").contains("полсекунды"));
    let fx = apply(&mut ui, pass(enter + ANSWER_DELAY, keys("\n")));
    assert!(fx.contains(&AppEffect::SendOp(Op::UserInput { text: line.into() })));
    assert!(
        !fx.iter()
            .any(|e| matches!(e, AppEffect::SendOp(Op::Typed { .. })))
    );
}

#[test]
fn a_line_break_at_the_end_is_only_trimmed_for_inspection() {
    for marked in [false, true] {
        for path in [r#""C:\docs\my scan.pdf""#, r"/docs/my\ scan.pdf"] {
            let mut ui = app();
            let at = Instant::now();
            let draft = format!("{path}\n\n");
            let batch = if marked {
                pass(at, [TermEvent::Paste(format!("{path}\r\n\r\n"))])
            } else {
                pass(at, keys(&draft))
            };
            assert!(apply(&mut ui, batch).is_empty());
            let enter = at + ANSWER_DELAY;
            assert_eq!(apply(&mut ui, pass(enter, keys("\n"))), [inspection(path)]);
            assert_eq!(ui.input.expanded_text(), draft);
            show_offer(&mut ui, path, enter);
            assert!(apply(&mut ui, pass(enter + ANSWER_DELAY, [key(KeyCode::Esc)])).is_empty());
            assert_eq!(ui.input.expanded_text(), draft);
            let fx = apply(&mut ui, pass(enter + ANSWER_DELAY * 2, keys("\n")));
            assert!(fx.contains(&AppEffect::SendOp(Op::UserInput { text: draft })));
        }
    }
}

#[test]
fn a_marked_paste_waits_for_the_first_enter_to_start_confirmation() {
    let mut ui = app();
    let at = Instant::now();
    let path = r"C:\docs\missing.png";
    let marked = TermEvent::Paste(path.into());
    assert_eq!(apply(&mut ui, pass(at, [marked])), [inspection(path)]);
    let note = inspected(&mut ui, path, None);
    assert!(format!("{note:?}").contains("Файл"));
    let enter = at + ANSWER_DELAY * 2;
    let hint = apply(&mut ui, pass(enter, keys("\n")));
    assert!(format!("{hint:?}").contains("полсекунды"));
    let early = enter + Duration::from_millis(100);
    assert!(apply(&mut ui, pass(early, keys("\n"))).is_empty());
    assert_eq!(ui.input.expanded_text(), path);
}

#[test]
fn an_unavailable_drive_keeps_the_draft_editable() {
    let at = Instant::now();
    let path = r"\\disk.invalid\docs\scan.pdf";
    for cancel in [false, true] {
        let mut ui = app();
        assert!(apply(&mut ui, pass(at, keys(path))).is_empty());
        let enter = at + ANSWER_DELAY;
        assert_eq!(apply(&mut ui, pass(enter, keys("\n"))), [inspection(path)]);
        if cancel {
            assert!(apply(&mut ui, pass(enter + ANSWER_DELAY, [key(KeyCode::Esc)])).is_empty());
        }
        let reply = FileReply::InspectionTimeout(path.into());
        let fx = ui.handle(AppInput::Host(HostReply::FilesForMessage(reply)));
        assert_eq!(fx.is_empty(), cancel);
        if !cancel {
            let note = format!("{fx:?}");
            assert!(note.contains("3 секунды") && note.contains("полсекунды"));
            let early = enter + Duration::from_millis(100);
            assert!(apply(&mut ui, pass(early, keys("\n"))).is_empty());
        }
        assert!(!screen(&ui).contains("Проверяю файл"));
        assert_eq!(ui.input.expanded_text(), path);
        assert!(apply(&mut ui, pass(enter + ANSWER_DELAY * 2, keys("!"))).is_empty());
        assert!(inspected(&mut ui, path, Some("scan.pdf")).is_empty());
        assert_eq!(ui.input.expanded_text(), format!("{path}!"));
    }
}
