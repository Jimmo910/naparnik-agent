use super::*;
use crate::app::{ANSWER_DELAY, ANSWER_GAP, AppInput, AppOptions, BURST_GAP, dialog_lines};
use crate::host::HostReply;
use naparnik_core::config::PermissionMode;

fn app() -> App {
    App::new(AppOptions {
        width: 100,
        height: 20,
        no_color: true,
        mode: PermissionMode::FullAuto,
        trusted: true,
    })
}

fn press(app: &mut App, code: KeyCode, at: Instant) -> Vec<AppEffect> {
    app.handle(AppInput::Key(KeyEvent::new(code, KeyModifiers::NONE), at))
}

fn enter(app: &mut App, message: &str) -> Vec<AppEffect> {
    app.input.set_text(message);
    app.last_key = None;
    press(app, KeyCode::Enter, Instant::now())
}

fn reply(app: &mut App, reply: FileReply) {
    app.handle(AppInput::Host(HostReply::FilesForMessage(reply)));
}

fn mark(app: &mut App) {
    reply(
        app,
        FileReply::Draft {
            marks: vec!["[1. a.pdf · 90 Б]".into()],
            report: Ok(None),
        },
    );
}

fn show(app: &mut App) -> Instant {
    let now = Instant::now();
    app.handle(AppInput::Tick(now));
    assert!(!dialog_lines(app, 100, 20).is_empty());
    now + ANSWER_DELAY
}

fn accept(app: &mut App) -> Vec<AppEffect> {
    let now = show(app);
    press(app, KeyCode::Left, now);
    press(app, KeyCode::Enter, now + ANSWER_GAP);
    app.handle(AppInput::Tick(now + ANSWER_GAP * 2))
}

#[test]
fn paste_and_drop_offer_only_a_checked_file_and_never_record_an_attachment() {
    for path in [
        "'/folder/a.pdf'",
        r"C:\folder\a.xlsx",
        "'file:///folder/a%20b.jpg' ",
    ] {
        let mut app = app();
        inspect(&mut app, path);
        assert!(app.input.is_empty());
        let window = format!("{:?}", dialog_lines(&app, 80, 15));
        assert!(window.contains("photo 1.jpg") && !window.contains("folder"));
        let fx = accept(&mut app);
        assert_eq!(
            fx,
            [request(FileRequest::Command(FileCommand::attach(path)))]
        );
        assert!(app.input.history().is_empty());
    }
}

fn inspect(app: &mut App, path: &str) {
    let fx = app.handle(AppInput::Paste(path.into()));
    assert_eq!(fx, [request(FileRequest::Inspect(path.into()))]);
    reply(
        app,
        FileReply::Inspected {
            paste: path.into(),
            name: Some("photo 1.jpg".into()),
        },
    );
}

#[test]
fn keep_and_escape_only_paste_even_with_a_draft_ready_for_upload() {
    for key in [KeyCode::Enter, KeyCode::Esc] {
        let mut app = app();
        mark(&mut app);
        let path = "'file:///folder/photo%201.jpg' ";
        inspect(&mut app, path);
        let at = show(&mut app);
        assert!(press(&mut app, key, at).is_empty());
        assert!(app.handle(AppInput::Tick(at + ANSWER_GAP)).is_empty());
        assert_eq!(app.input.expanded_text(), path);
        assert_eq!(app.files.marks.len(), 1);
        assert!(app.input.history().is_empty());
        let fx = press(&mut app, KeyCode::Enter, at + ANSWER_DELAY);
        assert!(
            matches!(&fx[..], [AppEffect::Host(HostRequest::FilesForMessage(
            FileRequest::Send { message, .. }
        ))] if message == path)
        );
    }
}

#[test]
fn a_path_after_a_command_stays_its_argument_even_with_a_draft() {
    for prefix in ["!open ", "/review "] {
        for draft in [false, true] {
            let mut app = app();
            if draft {
                mark(&mut app);
            }
            app.input.set_text(prefix);
            let path = "~/scan.pdf";
            assert!(app.handle(AppInput::Paste(path.into())).is_empty());
            assert!(!app.files.asking());
            let line = format!("{prefix}{path}");
            let op = if prefix == "!open " {
                Op::UserCommand {
                    command: format!("open {path}"),
                }
            } else {
                let Some(Command::Prompt(text)) = app.parse(&line) else {
                    panic!()
                };
                Op::UserInput { text }
            };
            let fx = press(&mut app, KeyCode::Enter, Instant::now());
            assert!(fx.contains(&AppEffect::SendOp(op)), "{fx:?}");
            assert!(!fx.iter().any(|e| matches!(e, AppEffect::Host(_))));
            assert_eq!(app.files.marks.len(), usize::from(draft));
            assert_eq!(app.input.history(), [line]);
        }
    }
}

#[test]
fn ordinary_text_and_commands_remain_in_history_with_no_offer_on_enter() {
    for line in [
        "~/in.csv сделай out.xlsx",
        r"C:\data\in.csv преобразуй в out.xlsx",
        "/my-command docs/spec.pdf",
        "/dir/file.pdf",
        "~/one.pdf ~/two.pdf",
        "~/a.bmp",
        "~/a.pdf",
    ] {
        let mut app = app();
        if line == "~/a.pdf" {
            app.input.set_text(line);
        } else {
            assert!(app.handle(AppInput::Paste(line.into())).is_empty());
        }
        assert_eq!(app.input.expanded_text(), line);
        let fx = press(&mut app, KeyCode::Enter, Instant::now());
        assert!(!app.files.asking());
        assert_eq!(app.input.history(), [line]);
        assert_eq!(
            fx.contains(&AppEffect::SendOp(Op::UserInput { text: line.into() })),
            !line.starts_with('/')
        );
    }
}

#[test]
fn missing_files_and_late_replies_never_eat_text() {
    for more in ["", " extra", "~/second.pdf"] {
        let mut app = app();
        let path = "~/first.pdf";
        app.handle(AppInput::Paste(path.into()));
        if !more.is_empty() {
            app.handle(AppInput::Paste(more.into()));
        }
        reply(
            &mut app,
            FileReply::Inspected {
                paste: path.into(),
                name: (!more.is_empty()).then(|| "first.pdf".into()),
            },
        );
        assert_eq!(app.input.expanded_text(), format!("{path}{more}"));
        assert!(!app.files.asking());
    }
}

#[test]
fn a_key_before_the_reply_or_another_paste_in_the_offer_keeps_both_parts() {
    let mut app = app();
    let path = "~/one.pdf";
    app.handle(AppInput::Paste(path.into()));
    press(&mut app, KeyCode::Char('!'), Instant::now());
    reply(
        &mut app,
        FileReply::Inspected {
            paste: path.into(),
            name: Some("one.pdf".into()),
        },
    );
    assert!(!app.files.asking());
    assert_eq!(app.input.expanded_text(), "~/one.pdf!");

    app.input.clear();
    inspect(&mut app, path);
    assert!(app.handle(AppInput::Paste(" ~/two.pdf".into())).is_empty());
    assert!(!app.files.asking());
    assert_eq!(app.input.expanded_text(), "~/one.pdf ~/two.pdf");
}

#[test]
fn a_paste_during_a_turn_goes_through_the_normal_queue() {
    use naparnik_core::queue::{MessageQueue, Queued};

    let mut app = app();
    let queue = MessageQueue::default();
    app.set_queue(queue.clone());
    app.handle(AppInput::Engine(Event::TurnStarted));
    for path in ["~/file.pdf", "/my-command docs/spec.pdf"] {
        assert!(app.handle(AppInput::Paste(path.into())).is_empty());
        app.last_key = None;
        press(&mut app, KeyCode::Enter, Instant::now());
    }
    assert_eq!(
        queue.snapshot(),
        [
            Queued::Message("~/file.pdf".into()),
            Queued::Command("/my-command docs/spec.pdf".into()),
        ]
    );
}

#[test]
fn a_mention_and_a_pasted_command_never_select_a_file() {
    let mut app = app();
    let message = "see @docs/a.png";
    assert!(
        enter(&mut app, message).contains(&AppEffect::SendOp(Op::UserInput {
            text: message.into()
        }))
    );
    app.handle(AppInput::Paste("/attach private-folder/a.pdf".into()));
    let fx = press(&mut app, KeyCode::Enter, Instant::now() + ANSWER_DELAY);
    assert!(
        !fx.iter()
            .any(|e| matches!(e, AppEffect::Host(_) | AppEffect::SendOp(_)))
    );
    assert!(!format!("{fx:?}").contains("private-folder"));
    assert!(
        app.input
            .history()
            .iter()
            .all(|s| !s.contains("private-folder"))
    );
}

#[test]
fn marks_are_not_message_text_and_delete_removes_the_selection() {
    let mut app = app();
    let label = "[1. a.pdf · 90 Б]";
    assert!(
        enter(&mut app, label).contains(&AppEffect::SendOp(Op::UserInput { text: label.into() }))
    );
    assert!(app.files.marks.is_empty());
    mark(&mut app);
    assert!(app.input.is_empty());
    assert!(format!("{:?}", app.file_and_queue_lines(80)).contains(label));
    let now = Instant::now() + ANSWER_DELAY;
    press(&mut app, KeyCode::Up, now);
    let fx = press(&mut app, KeyCode::Delete, now + BURST_GAP);
    assert!(fx.contains(&request(FileRequest::Command(FileCommand::Remove(0)))));
}

#[test]
fn neither_question_takes_pasted_text_or_defaults_to_yes() {
    for question in ["read outside", "store files"] {
        let mut ui = app();
        reply(&mut ui, FileReply::Question(question.into()));
        assert!(ui.handle(AppInput::Paste("да\ny\n".into())).is_empty());
        let now = show(&mut ui);
        press(&mut ui, KeyCode::Left, now);
        press(&mut ui, KeyCode::Enter, now + ANSWER_GAP);
        ui.handle(AppInput::Paste("\ny".into()));
        let fx = ui.handle(AppInput::Tick(now + ANSWER_DELAY));
        assert!(!fx.contains(&request(FileRequest::Answer(true))));
        press(&mut ui, KeyCode::Enter, now + ANSWER_DELAY);
        let fx = ui.handle(AppInput::Tick(now + ANSWER_DELAY * 2));
        assert!(fx.contains(&request(FileRequest::Answer(false))));
        let mut ui = app();
        reply(&mut ui, FileReply::Question(question.into()));
        assert!(accept(&mut ui).contains(&request(FileRequest::Answer(true))));
    }
}

#[test]
fn empty_and_busy_submissions_keep_the_draft_out_of_the_queue() {
    let mut app = app();
    mark(&mut app);
    let fx = enter(&mut app, "");
    assert!(format!("{fx:?}").contains("Добавьте вопрос"));
    app.handle(AppInput::Engine(Event::TurnStarted));
    let fx = enter(&mut app, "check");
    assert!(format!("{fx:?}").contains("Дождитесь"));
    assert_eq!(app.input.expanded_text(), "check");
    assert!(app.queue_lines(80).is_empty());
}

#[test]
fn interrupt_and_a_returned_draft_restore_the_question_and_marks() {
    let mut app = app();
    mark(&mut app);
    let fx = enter(&mut app, "check");
    assert!(fx.contains(&request(FileRequest::Send {
        message: "check".into(),
        typed: None
    })));
    app.handle(AppInput::Engine(Event::TurnStarted));
    let fx = press(&mut app, KeyCode::Esc, Instant::now() + ANSWER_DELAY);
    assert!(fx.contains(&AppEffect::SendOp(Op::Interrupt)));
    let fx = app.handle(AppInput::Engine(Event::TurnInterrupted));
    assert!(fx.contains(&request(FileRequest::Recover)));
    mark(&mut app);
    assert_eq!(app.input.expanded_text(), "check");
    assert_eq!(app.files.marks.len(), 1);
}

#[test]
fn an_empty_paste_explains_how_to_attach_an_image() {
    let mut app = app();
    let fx = app.handle(AppInput::Paste(String::new()));
    assert!(format!("{fx:?}").contains("/attach --clipboard"));
    assert!(app.input.is_empty());
}

#[test]
fn tab_completes_only_local_files_and_the_path_is_not_recalled() {
    let mut app = app();
    app.input.set_files(vec!["a b.pdf".into(), "a.txt".into()]);
    enter(&mut app, "/attach");
    assert_eq!(app.input.text(), "/attach ");
    let now = Instant::now() + ANSWER_DELAY;
    press(&mut app, KeyCode::Tab, now);
    assert_eq!(app.input.text(), "/attach \"a b.pdf\" ");
    let fx = press(&mut app, KeyCode::Enter, now + BURST_GAP);
    assert!(fx.contains(&request(FileRequest::Command(FileCommand::Add(
        "a b.pdf".into()
    )))));
    assert!(app.input.history().is_empty());
}

#[test]
fn progress_uses_the_service_name_and_confirmation_puts_the_mark_in_history() {
    let mut app = app();
    mark(&mut app);
    enter(&mut app, "check");
    for (processing, expected) in [
        (false, "2 из 3 · a.pdf · 65 %"),
        (true, "обрабатывает a.pdf"),
    ] {
        app.handle(AppInput::Engine(Event::AttachmentProgress {
            filename: "a.pdf".into(),
            index: 2,
            total: 3,
            sent: 65,
            size_bytes: 100,
            processing,
        }));
        assert!(format!("{:?}", app.file_and_queue_lines(100)).contains(expected));
    }
    let event = serde_json::from_value(serde_json::json!({
        "type":"user_message", "text":"check", "attachments":[{
            "uuid":"00000000-0000-4000-8000-000000000081",
            "filename":"stored.pdf", "size_bytes":100, "kind":"document"
        }]
    }))
    .unwrap();
    let fx = app.handle(AppInput::Engine(event));
    assert!(format!("{fx:?}").contains("[1. stored.pdf · 100 Б]"));
    assert!(app.files.marks.is_empty());
}
