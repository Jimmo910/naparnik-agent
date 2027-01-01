use super::*;
use crate::app::{ANSWER_DELAY, ANSWER_GAP, dialog_lines};
use crate::host::{FileReply, FileRequest, HostReply, HostRequest};
use naparnik_core::protocol::{ApprovalKind, Event};
use naparnik_core::slash::files;
use ratatui::{Terminal, backend::TestBackend};

fn inspected(ui: &mut App, name: Option<&str>) -> Vec<AppEffect> {
    let reply = FileReply::Inspected {
        id: 1,
        result: name.map(str::to_owned).ok_or(files::text::PATH_UNAVAILABLE),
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
    AppEffect::Host(HostRequest::FilesForMessage(FileRequest::Inspect {
        id: 1,
        path: path.into(),
    }))
}

fn check_fast_path(ui: &mut App, path: &str, mut enter: Instant) -> Instant {
    if path.starts_with(r"\\") {
        let hint = apply(ui, pass(enter, keys("\n")));
        assert!(matches!(&hint[..], [AppEffect::InsertHistory(_)]));
        assert!(format!("{hint:?}").contains("полсекунды"));
        enter += ANSWER_DELAY;
    }
    assert_eq!(apply(ui, pass(enter, keys("\n"))), [inspection(path)]);
    enter
}

fn show_offer(app: &mut App, at: Instant) {
    assert!(inspected(app, Some("my scan.pdf")).is_empty());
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
        let enter = check_fast_path(&mut ui, path, at + ANSWER_DELAY);
        show_offer(&mut ui, enter);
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
    show_offer(&mut ui, enter);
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
        let status = screen(&ui);
        assert!(status.contains("Отправка: Enter дважды с паузой."));
        assert!(status.contains("режим: ask"));
        let later = at + ANSWER_DELAY * 2;
        let hint = apply(&mut ui, pass(later, keys("\n")));
        assert!(format!("{hint:?}").contains("полсекунды"));
        assert!(!screen(&ui).contains("Enter дважды с паузой"));
        assert_eq!(ui.input.text(), draft);
        assert!(ui.input.history().is_empty());
    }
}

#[test]
fn a_fast_final_pair_explains_why_the_command_stays_in_the_field() {
    for (prefix, pair) in [("/n", "ew"), ("/m", "cp"), ("!", "ls")] {
        let mut ui = app();
        let mut at = Instant::now();
        let gap = Duration::from_millis(100);
        for event in keys(prefix) {
            assert!(apply(&mut ui, pass(at, [event])).is_empty());
            at += gap;
        }
        assert!(apply(&mut ui, pass(at, keys(pair))).is_empty());
        let hint = apply(&mut ui, pass(at + gap, keys("\n")));
        assert!(matches!(&hint[..], [AppEffect::InsertHistory(_)]));
        assert!(format!("{hint:?}").contains("Похоже на вставку"));
        assert_eq!(ui.input.text(), format!("{prefix}{pair}"));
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
fn refused_text_with_a_slash_prompts_for_escape_before_a_choice() {
    for end in [KeyCode::Esc, KeyCode::Enter] {
        let shown = Instant::now();
        let mut ui = permission_question(shown);
        let mut at = shown + ANSWER_DELAY;
        assert!(apply(&mut ui, pass(at, keys("src/main.rs"))).is_empty());
        for code in [KeyCode::Char('y'), KeyCode::Tab] {
            assert!(screen(&ui).contains("нажмите Esc, затем ответьте"));
            at += ANSWER_DELAY * 2;
            assert!(apply(&mut ui, pass(at, [key(code)])).is_empty());
            assert!(ui.handle(AppInput::Tick(at + ANSWER_DELAY)).is_empty());
            assert!(ui.approval.as_ref().unwrap().comment.is_none());
            for width in [40, 60, 80] {
                let hint = dialog_lines(&ui, width, 24).last().unwrap().to_string();
                assert!(
                    hint.contains("текст не принят") && hint.contains("Esc"),
                    "{hint}"
                );
                assert!(!hint.contains("y/n") && !hint.contains("Tab"), "{hint}");
            }
        }
        at += ANSWER_DELAY * 2;
        assert!(apply(&mut ui, pass(at, [key(end)])).is_empty());
        assert!(screen(&ui).contains("Tab — пояснение"));
        assert!(apply(&mut ui, pass(at + ANSWER_DELAY, keys("\t"))).is_empty());
        assert_eq!(ui.approval.as_ref().unwrap().comment.as_deref(), Some(""));
        assert!(!screen(&ui).contains("текст не принят"));
    }
}

#[test]
fn the_permission_hint_stays_until_a_separate_choice() {
    use naparnik_core::protocol::Decision;

    for choice in [
        KeyCode::Tab,
        KeyCode::Down,
        KeyCode::Char('n'),
        KeyCode::Char('y'),
    ] {
        let shown = Instant::now();
        let mut ui = permission_question(shown);
        let at = shown + ANSWER_DELAY;
        let hint = "y/n — ответ, Tab — пояснение";
        let skipped = "Первое нажатие пропускается";
        assert!(!screen(&ui).contains(hint));
        assert!(apply(&mut ui, pass(at, keys("y\n"))).is_empty());
        assert!(screen(&ui).contains(hint));
        assert!(screen(&ui).contains(skipped));
        let first = at + ANSWER_DELAY * 5;
        assert!(apply(&mut ui, pass(first, [key(choice)])).is_empty());
        for gap in [ANSWER_GAP, Duration::from_millis(100), ANSWER_DELAY] {
            assert!(ui.handle(AppInput::Tick(first + gap)).is_empty());
            assert!(ui.approval.as_ref().unwrap().comment.is_none());
            assert!(screen(&ui).contains(hint));
            assert!(!screen(&ui).contains(skipped));
        }
        let next = first + ANSWER_DELAY * 2;
        assert!(apply(&mut ui, pass(next, [key(choice)])).is_empty());
        let fx = ui.handle(AppInput::Tick(next + ANSWER_DELAY));
        assert!(!screen(&ui).contains(hint));
        if let KeyCode::Char(c) = choice {
            let decision = if c == 'y' {
                Decision::Allow
            } else {
                Decision::Deny { comment: None }
            };
            assert_eq!(
                fx,
                [AppEffect::SendOp(Op::Approval {
                    request_id: 42,
                    decision,
                })]
            );
        } else {
            assert!(fx.is_empty());
            let prompt = ui.approval.as_ref().unwrap();
            let comment = (choice == KeyCode::Tab).then_some("");
            assert_eq!(prompt.comment.as_deref(), comment);
            assert_eq!(prompt.selected, (choice == KeyCode::Down).then_some(0));
        }
    }
}

#[test]
fn the_one_line_paste_hint_names_only_available_keys() {
    for kind in [
        ApprovalKind::Tool,
        ApprovalKind::Unsandboxed,
        ApprovalKind::ServerTool,
        ApprovalKind::ContinueTurn,
        ApprovalKind::RestoreDirs,
        ApprovalKind::ServerToolLimit,
    ] {
        let shown = Instant::now();
        let mut ui = permission_question(shown);
        ui.approval.as_mut().unwrap().kind = kind;
        let at = shown + ANSWER_DELAY;
        assert!(apply(&mut ui, pass(at, keys("y\n"))).is_empty());
        let comment = kind != ApprovalKind::ServerToolLimit;
        check_permission_hints(&ui, comment, true);
        assert!(apply(&mut ui, pass(at + ANSWER_DELAY, keys("n"))).is_empty());
        check_permission_hints(&ui, comment, false);
    }
}

fn check_permission_hints(ui: &App, comment: bool, burst: bool) {
    for width in 40..=100 {
        let lines = dialog_lines(ui, width, 24);
        let hint = lines.last().unwrap();
        assert!(hint.width() <= usize::from(width));
        let hint = hint.to_string();
        assert!(hint.contains("текст не принят"), "{hint}");
        assert!(hint.contains("y/n"), "{hint}");
        assert_eq!(hint.contains("Tab"), comment);
        assert_eq!(hint.contains("Tab — пояснение"), comment && width >= 60);
        let ending = match (burst, comment, width) {
            (true, _, ..60) => "со 2-го раза",
            (true, true, 60..80) => "Со второго нажатия",
            (true, _, _) => "Первое нажатие пропускается",
            (false, true, ..60) => "повторите y/n или Tab",
            (false, false, ..60) => "повторите y/n",
            (false, true, 60..80) => "Не вышло? Повторите",
            (false, _, _) => "Не сработало? Нажмите ещё раз",
        };
        assert!(hint.ends_with(ending), "{width}: {hint}");
    }
}

#[test]
fn tabs_with_pasted_text_keep_the_permission_question_open() {
    let shown = Instant::now();
    let at = shown + ANSWER_DELAY;
    let later = at + ANSWER_DELAY * 2;
    let tab = key(KeyCode::Tab);
    let paste = TermEvent::Paste("draft\tmore".into());
    for batch in [
        pass(at + Duration::from_millis(1), keys("\t")),
        pass(at + Duration::from_millis(100), keys("\t")),
        pass(later, keys("y\t")),
        pass(later, keys("\ttext")),
        pass(later, [tab.clone(), paste.clone()]),
        pass(later, [paste, tab]),
    ] {
        let mut ui = permission_question(shown);
        assert!(apply(&mut ui, pass(at, keys("y\n"))).is_empty());
        assert!(apply(&mut ui, batch).is_empty());
        assert!(ui.handle(AppInput::Tick(later + ANSWER_DELAY)).is_empty());
        assert!(ui.approval.as_ref().unwrap().comment.is_none());
        assert!(screen(&ui).contains(crate::text::TEXT_REFUSED));
    }
}

#[test]
fn the_hint_stays_with_text_across_separate_reads() {
    let shown = Instant::now();
    let at = shown + ANSWER_DELAY;
    let tab = at + ANSWER_DELAY * 2;
    let next = tab + Duration::from_millis(150);
    for batch in [
        pass(next, keys("y\n")),
        pass(next, [TermEvent::Paste("draft".into())]),
    ] {
        let mut ui = permission_question(shown);
        assert!(apply(&mut ui, pass(at, keys("y\n"))).is_empty());
        assert!(apply(&mut ui, pass(tab, keys("\t"))).is_empty());
        for gap in [ANSWER_GAP, Duration::from_millis(100)] {
            assert!(ui.handle(AppInput::Tick(tab + gap)).is_empty());
        }
        assert!(apply(&mut ui, batch).is_empty());
        assert!(ui.handle(AppInput::Tick(next + ANSWER_DELAY)).is_empty());
        assert!(ui.approval.as_ref().unwrap().comment.is_none());
        assert!(screen(&ui).contains("Tab — пояснение"));
    }
}

#[test]
fn a_marked_paste_shows_the_hint_until_the_comment_opens() {
    let shown = Instant::now();
    let mut ui = permission_question(shown);
    let at = shown + ANSWER_DELAY;
    let paste = TermEvent::Paste("y\ttext".into());
    assert!(apply(&mut ui, pass(at, [paste])).is_empty());
    assert!(ui.approval.as_ref().unwrap().comment.is_none());
    assert!(screen(&ui).contains("Tab — пояснение. Не сработало? Нажмите ещё раз"));
    assert!(!screen(&ui).contains("Первое нажатие пропускается"));
    let tab = at + ANSWER_DELAY;
    assert!(apply(&mut ui, pass(tab, keys("\t"))).is_empty());
    assert_eq!(ui.approval.as_ref().unwrap().comment.as_deref(), Some(""));
    assert!(!screen(&ui).contains("текст не принят"));
}

#[test]
fn history_search_only_reports_line_breaks_inserted_into_the_draft() {
    let mut ui = app();
    ui.input.set_history(vec!["draft".into()]);
    let search = TermEvent::Key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    let events = [search].into_iter().chain(keys("draft\n"));
    assert!(apply(&mut ui, pass(Instant::now(), events)).is_empty());
    assert_eq!(ui.input.text(), "draft");
    assert!(!screen(&ui).contains("Enter дважды с паузой"));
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
        let enter = check_fast_path(&mut ui, path, at + Duration::from_millis(50));
        assert_eq!(ui.input.expanded_text(), path);
        assert!(screen(&ui).contains("Проверяю файл"));
        let hint = inspected(&mut ui, None);
        assert!(matches!(&hint[..], [AppEffect::InsertHistory(_)]));
        assert_eq!(
            format!("{hint:?}").contains("Файл не найден"),
            files::path_token(path)
        );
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
    let fx = inspected(&mut ui, None);
    assert!(!format!("{fx:?}").contains("Файл не найден"));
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
            show_offer(&mut ui, enter);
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
    let note = inspected(&mut ui, None);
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
        let enter = check_fast_path(&mut ui, path, at + ANSWER_DELAY);
        if cancel {
            assert!(apply(&mut ui, pass(enter + ANSWER_DELAY, [key(KeyCode::Esc)])).is_empty());
        }
        let reply = FileReply::Inspected {
            id: 1,
            result: Err(files::text::PATH_TIMEOUT),
        };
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
        assert!(inspected(&mut ui, Some("scan.pdf")).is_empty());
        let separator = if cancel { "" } else { "\n\n" };
        assert_eq!(ui.input.expanded_text(), format!("{path}{separator}!"));
    }
}

#[test]
fn text_with_a_line_break_is_refused_in_the_open_file_offer() {
    for path in [
        r"C:\docs\a.png",
        r#""C:\docs\my scan.pdf""#,
        "~/docs/a.png",
        r"\\disk.invalid\docs\a.png",
        "file:///docs/a.png",
    ] {
        for tail in ["y", "1", "да"] {
            for delay in [40, 100, 300, 600] {
                let mut ui = app();
                let at = Instant::now();
                let gap = Duration::from_millis(delay);
                assert!(apply(&mut ui, pass(at, keys(path))).is_empty());
                let enter = check_fast_path(&mut ui, path, at + Duration::from_millis(50));
                show_offer(&mut ui, enter);
                assert!(apply(&mut ui, pass(enter + gap, keys(tail))).is_empty());
                assert!(apply(&mut ui, pass(enter + gap * 2, keys("\n"))).is_empty());
                assert!(
                    ui.handle(AppInput::Tick(enter + gap * 2 + ANSWER_DELAY))
                        .is_empty()
                );
                assert!(ui.dialog_open());
                assert!(screen(&ui).contains(crate::text::TEXT_REFUSED));
                let later = enter + gap * 2 + ANSWER_DELAY * 2;
                assert!(apply(&mut ui, pass(later, keys("\n"))).is_empty());
                assert!(ui.handle(AppInput::Tick(later + ANSWER_DELAY)).is_empty());
                assert!(screen(&ui).contains(crate::text::TEXT_REFUSED));
                let back = later + ANSWER_DELAY * 2;
                assert!(apply(&mut ui, pass(back, [key(KeyCode::Esc)])).is_empty());
                assert_eq!(ui.input.expanded_text(), path);
                assert!(ui.input.history().is_empty());
            }
        }
    }
}

#[test]
fn early_enter_after_a_path_hint_keeps_only_fast_input_separators() {
    let path = "~/docs/scan.pdf";
    for fast in [false, true] {
        let mut ui = app();
        let mut at = Instant::now();
        for event in keys(path) {
            if !fast {
                at += Duration::from_millis(80);
            }
            assert!(apply(&mut ui, pass(at, [event])).is_empty());
        }
        let first = check_fast_path(&mut ui, path, at + ANSWER_DELAY);
        assert!(!inspected(&mut ui, None).is_empty());
        let early = first + Duration::from_millis(100);
        assert!(apply(&mut ui, pass(early, keys("\n"))).is_empty());
        assert_eq!(ui.input.expanded_text(), path);
        assert!(apply(&mut ui, pass(early + ANSWER_DELAY, keys("x"))).is_empty());
        let breaks = if fast { "\n\n" } else { "" };
        assert_eq!(ui.input.expanded_text(), format!("{path}{breaks}x"));
        assert!(ui.input.history().is_empty());
    }
}

#[test]
fn a_blank_line_survives_a_path_check() {
    for finish in [false, true] {
        let mut ui = app();
        let at = Instant::now();
        let path = "~/docs/scan.pdf";
        assert!(apply(&mut ui, pass(at, keys(path))).is_empty());
        let first = check_fast_path(&mut ui, path, at + ANSWER_DELAY);
        let next = first + ANSWER_DELAY;
        assert!(apply(&mut ui, pass(next, keys("\n"))).is_empty());
        if finish {
            assert!(matches!(
                &inspected(&mut ui, None)[..],
                [AppEffect::InsertHistory(_)]
            ));
        }
        assert!(apply(&mut ui, pass(next + ANSWER_DELAY, keys("x"))).is_empty());
        assert_eq!(ui.input.expanded_text(), format!("{path}\n\nx"));
        assert!(ui.input.history().is_empty());
    }
}

#[test]
fn a_fast_path_keeps_the_break_during_and_after_inspection() {
    for (path, failure) in [
        ("~/docs/scan.pdf", false),
        ("~/docs/scan.pdf", true),
        ("~/docs/file read this.pdf", true),
        (r"\\disk.invalid\docs\a.pdf", false),
    ] {
        let mut ui = app();
        let at = Instant::now();
        assert!(apply(&mut ui, pass(at, keys(path))).is_empty());
        let first = apply(&mut ui, pass(at + ANSWER_DELAY, keys("\n")));
        assert!(!first.is_empty());
        if failure {
            assert_eq!(first, [inspection(path)]);
            assert!(matches!(
                &inspected(&mut ui, None)[..],
                [AppEffect::InsertHistory(_)]
            ));
        }
        assert!(apply(&mut ui, pass(at + ANSWER_DELAY * 2, keys("y"))).is_empty());
        let fx = apply(&mut ui, pass(at + ANSWER_DELAY * 3, keys("\n")));
        assert!(matches!(&fx[..], [AppEffect::InsertHistory(_)]));
        assert_eq!(ui.input.expanded_text(), format!("{path}\ny"));
        assert!(ui.input.history().is_empty());
    }
}

#[test]
fn a_returned_path_waits_half_a_second_before_submission() {
    let path = "~/docs/scan.pdf";
    for close in [KeyCode::Enter, KeyCode::Esc] {
        let mut ui = app();
        let at = Instant::now();
        assert!(apply(&mut ui, pass(at, keys(path))).is_empty());
        let open = check_fast_path(&mut ui, path, at + ANSWER_DELAY);
        show_offer(&mut ui, open);
        let choice = open + ANSWER_DELAY;
        assert!(apply(&mut ui, pass(choice, [key(close)])).is_empty());
        assert!(
            ui.handle(AppInput::Tick(choice + Duration::from_millis(40)))
                .is_empty()
        );
        assert_eq!(ui.input.expanded_text(), path);
        let returned = if close == KeyCode::Enter {
            choice + Duration::from_millis(40)
        } else {
            choice
        };
        let early = returned + Duration::from_millis(470);
        assert!(apply(&mut ui, pass(early, keys("\n"))).is_empty());
        assert_eq!(ui.input.expanded_text(), path);
        let fx = apply(&mut ui, pass(returned + ANSWER_DELAY, keys("\n")));
        assert!(fx.contains(&AppEffect::SendOp(Op::UserInput { text: path.into() })));
    }
}

#[test]
fn a_second_line_break_leaves_the_file_question_open() {
    let mut ui = app();
    let at = Instant::now();
    let path = "~/docs/scan.pdf";
    assert!(apply(&mut ui, pass(at, keys(path))).is_empty());
    let open = check_fast_path(&mut ui, path, at + ANSWER_DELAY);
    show_offer(&mut ui, open);
    let first = open + ANSWER_DELAY;
    assert!(apply(&mut ui, pass(first, keys("\n"))).is_empty());
    assert!(apply(&mut ui, pass(first + Duration::from_millis(40), keys("\n"))).is_empty());
    assert!(ui.handle(AppInput::Tick(first + ANSWER_DELAY)).is_empty());
    assert!(ui.dialog_open());
}

#[test]
fn the_file_offer_refuses_text_for_marked_and_hand_typed_paths() {
    let path = "~/docs/a.png";
    for marked in [false, true] {
        let mut ui = app();
        let mut at = Instant::now();
        let check = if marked {
            apply(&mut ui, pass(at, [TermEvent::Paste(path.into())]))
        } else {
            for event in keys(path) {
                at += Duration::from_millis(80);
                assert!(apply(&mut ui, pass(at, [event])).is_empty());
            }
            at += ANSWER_DELAY;
            apply(&mut ui, pass(at, keys("\n")))
        };
        assert_eq!(check, [inspection(path)]);
        show_offer(&mut ui, at);
        let later = at + ANSWER_DELAY;
        assert!(apply(&mut ui, pass(later, keys("y"))).is_empty());
        assert!(apply(&mut ui, pass(later + ANSWER_DELAY, keys("\n"))).is_empty());
        assert!(
            ui.handle(AppInput::Tick(later + ANSWER_DELAY * 2))
                .is_empty()
        );
        assert!(ui.dialog_open());
        assert!(screen(&ui).contains(crate::text::TEXT_REFUSED));
        let joined = later + ANSWER_DELAY * 3;
        assert!(apply(&mut ui, pass(joined, keys("y\n"))).is_empty());
        assert!(ui.handle(AppInput::Tick(joined + ANSWER_DELAY)).is_empty());
        assert!(screen(&ui).contains(crate::text::TEXT_REFUSED));
        let back = joined + ANSWER_DELAY * 2;
        assert!(apply(&mut ui, pass(back, [key(KeyCode::Esc)])).is_empty());
        assert_eq!(ui.input.expanded_text(), path);
    }
}

#[test]
fn a_fast_path_keeps_its_line_break_after_browsing_history() {
    let path = "~/docs/scan.pdf";
    let mut ui = app();
    ui.input.set_history(vec!["old".into()]);
    let mut at = Instant::now();
    assert!(apply(&mut ui, pass(at, keys(path))).is_empty());
    for (code, expected) in [(KeyCode::Up, "old"), (KeyCode::Down, path)] {
        at += ANSWER_DELAY;
        assert!(apply(&mut ui, pass(at, [key(code)])).is_empty());
        assert_eq!(ui.input.expanded_text(), expected);
    }
    at += ANSWER_DELAY;
    assert_eq!(apply(&mut ui, pass(at, keys("\n"))), [inspection(path)]);
    assert!(apply(&mut ui, pass(at + ANSWER_DELAY, keys("next"))).is_empty());
    assert!(inspected(&mut ui, Some("scan.pdf")).is_empty());
    assert_eq!(ui.input.expanded_text(), format!("{path}\nnext"));
    assert!(!ui.dialog_open());
    assert_eq!(ui.input.history(), ["old"]);
}

#[test]
fn a_returned_path_keeps_its_origin_when_extended() {
    let path = "~/docs/scan.pdf";
    for close in [KeyCode::Esc, KeyCode::Enter] {
        for origin in ["typed", "marked", "fast"] {
            let mut ui = app();
            let mut at = Instant::now();
            if origin == "marked" {
                let paste = TermEvent::Paste(path.into());
                assert_eq!(apply(&mut ui, pass(at, [paste])), [inspection(path)]);
            } else {
                for event in keys(path) {
                    if origin == "typed" {
                        at += Duration::from_millis(80);
                    }
                    assert!(apply(&mut ui, pass(at, [event])).is_empty());
                }
                assert_eq!(
                    apply(&mut ui, pass(at + ANSWER_DELAY, keys("\n"))),
                    [inspection(path)]
                );
            }
            let open = at + ANSWER_DELAY;
            show_offer(&mut ui, open);
            let later = open + ANSWER_DELAY;
            assert!(apply(&mut ui, pass(later, [key(close)])).is_empty());
            assert!(ui.handle(AppInput::Tick(later + ANSWER_DELAY)).is_empty());
            assert_eq!(ui.input.expanded_text(), path);
            assert!(apply(&mut ui, pass(later + ANSWER_DELAY * 2, keys("x"))).is_empty());
            let fx = apply(&mut ui, pass(later + ANSWER_DELAY * 3, keys("\n")));
            if origin == "typed" {
                assert!(fx.contains(&AppEffect::SendOp(Op::UserInput {
                    text: format!("{path}x")
                })));
                continue;
            }
            assert!(matches!(&fx[..], [AppEffect::InsertHistory(_)]), "{fx:?}");
            assert_eq!(ui.input.expanded_text(), format!("{path}x"));
            assert!(ui.input.history().is_empty());
        }
    }
}

#[test]
fn a_fast_network_path_waits_for_confirmation_after_the_hint() {
    for path in [
        r"\\disk.invalid\docs\a.pdf",
        r#""\\?\UNC\disk.invalid\docs\my scan.pdf""#,
        "//disk.invalid/share/a.pdf",
        "file://disk.invalid/docs/a.pdf",
    ] {
        for delay in [60, 600] {
            let mut ui = app();
            let at = Instant::now();
            assert!(apply(&mut ui, pass(at, keys(path))).is_empty());
            let enter = at + Duration::from_millis(delay);
            let hint = apply(&mut ui, pass(enter, keys("\n")));
            assert!(matches!(&hint[..], [AppEffect::InsertHistory(_)]), "{path}");
            assert!(format!("{hint:?}").contains("прикрепить ли файл"));
            let drawn = enter + Duration::from_millis(40);
            InputWork::default().finish_frame(&mut ui, None, enter, drawn);
            let early = drawn + Duration::from_millis(499);
            assert!(apply(&mut ui, pass(early, keys("\n"))).is_empty());
            assert_eq!(ui.input.expanded_text(), path);
            assert!(ui.input.history().is_empty());
            let confirmed = apply(&mut ui, pass(drawn + ANSWER_DELAY, keys("\n")));
            assert_eq!(confirmed, [inspection(path)]);
        }
    }
}

#[test]
fn remote_paths_wait_for_a_separate_enter() {
    for path in [
        r"\\disk.invalid\docs\a.pdf",
        r#""\\?\UNC\disk.invalid\docs\my scan.pdf""#,
        "//disk.invalid/share/a.pdf",
        "'file://disk.invalid/docs/a.pdf'",
        "file:////disk.invalid/docs/a.pdf",
        "file://localhost//disk.invalid/docs/a.pdf",
        "file:///%2Fdisk.invalid/docs/a.pdf",
    ] {
        let mut ui = app();
        let at = Instant::now();
        assert!(
            apply(&mut ui, pass(at, [TermEvent::Paste(path.into())])).is_empty(),
            "{path}"
        );
        assert_eq!(ui.input.expanded_text(), path);
        assert_eq!(
            apply(&mut ui, pass(at + ANSWER_DELAY, keys("\n"))),
            [inspection(path)]
        );
    }
}

#[test]
fn a_sentence_in_a_marked_paste_is_ready_as_text_on_enter() {
    for line in [
        r"C:\Базы\Торговля выгрузи остатки в отчёт.xlsx",
        "~/project найди отчёт.docx",
        r"C:\data\in.csv преобразуй в out\b.xlsx",
        "/Users/example/project найди отчёт.docx",
    ] {
        let mut ui = app();
        let at = Instant::now();
        let marked = TermEvent::Paste(line.into());
        assert_eq!(apply(&mut ui, pass(at, [marked])), [inspection(line)]);
        assert!(inspected(&mut ui, None).is_empty());
        assert_eq!(ui.input.expanded_text(), line);
        let fx = apply(&mut ui, pass(at + ANSWER_DELAY, keys("\n")));
        assert!(fx.contains(&AppEffect::SendOp(Op::UserInput { text: line.into() })));
    }
}

#[test]
fn a_sentence_starting_with_a_share_can_be_kept_as_text() {
    let mut ui = app();
    let line = r"\\disk.invalid\bases\Торговля выгрузи остатки в отчёт.xlsx";
    let at = Instant::now();
    let marked = TermEvent::Paste(line.into());
    assert!(apply(&mut ui, pass(at, [marked])).is_empty());
    assert_eq!(
        apply(&mut ui, pass(at + ANSWER_DELAY, keys("\n"))),
        [inspection(line)]
    );
    assert!(inspected(&mut ui, Some(line)).is_empty());
    let shown = at + ANSWER_DELAY;
    assert!(ui.handle(AppInput::Tick(shown)).is_empty());
    assert!(screen(&ui).contains(r"\\disk.invalid\bases"));
    assert!(screen(&ui).contains(files::text::KEEP));
    let choose = shown + ANSWER_DELAY;
    assert!(apply(&mut ui, pass(choose, keys("\n"))).is_empty());
    assert!(ui.handle(AppInput::Tick(choose + ANSWER_DELAY)).is_empty());
    assert!(!ui.dialog_open());
    assert_eq!(ui.input.expanded_text(), line);
    let fx = apply(&mut ui, pass(choose + ANSWER_DELAY * 2, keys("\n")));
    assert!(fx.contains(&AppEffect::SendOp(Op::UserInput { text: line.into() })));
}

#[test]
fn a_confirmed_message_from_history_or_the_queue_sends_on_enter() {
    let message = "question";
    let send = AppEffect::SendOp(Op::UserInput {
        text: message.into(),
    });
    let search = TermEvent::Key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    let by_search = vec![search, key(KeyCode::Char('q')), key(KeyCode::Enter)];
    for (queued, recall) in [
        (false, vec![key(KeyCode::Up)]),
        (false, by_search),
        (true, vec![]),
    ] {
        let mut ui = app();
        if queued {
            ui.handle(AppInput::Engine(Event::TurnStarted));
        }
        let mut at = Instant::now();
        assert!(apply(&mut ui, pass(at, keys(message))).is_empty());
        at += ANSWER_DELAY;
        let hint = apply(&mut ui, pass(at, keys("\n")));
        assert!(format!("{hint:?}").contains("полсекунды"));
        at += ANSWER_DELAY;
        let confirmed = apply(&mut ui, pass(at, keys("\n")));
        assert!(ui.input.is_empty());
        assert_eq!(ui.input.history(), [message]);
        if queued {
            assert!(confirmed.is_empty());
            ui.handle(AppInput::Engine(Event::TurnInterrupted));
        } else {
            assert!(confirmed.contains(&send));
        }
        for event in recall {
            at += ANSWER_DELAY;
            assert!(apply(&mut ui, pass(at, [event])).is_empty());
        }
        assert_eq!(ui.input.expanded_text(), message);
        at += ANSWER_DELAY;
        assert!(apply(&mut ui, pass(at, keys("\n"))).contains(&send));
    }
}

#[test]
fn the_original_draft_keeps_its_confirmation_across_history_and_search() {
    for search in [false, true] {
        let mut ui = app();
        ui.input.set_history(vec!["item".into()]);
        let mut at = Instant::now();
        assert!(apply(&mut ui, pass(at, keys("draft"))).is_empty());
        let ctrl_r = TermEvent::Key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
        let events = if search {
            vec![ctrl_r, key(KeyCode::Char('i')), key(KeyCode::Esc)]
        } else {
            vec![key(KeyCode::Up), key(KeyCode::Down)]
        };
        for event in events {
            at += ANSWER_DELAY;
            assert!(apply(&mut ui, pass(at, [event])).is_empty());
        }
        let hint = apply(&mut ui, pass(at + ANSWER_DELAY, keys("\n")));
        assert!(format!("{hint:?}").contains("полсекунды"));
        assert_eq!(ui.input.expanded_text(), "draft");
    }
}
