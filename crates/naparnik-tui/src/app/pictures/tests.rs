use super::*;
use crate::app::{ANSWER_DELAY, AppInput, AppOptions, BURST_GAP, dialog_lines};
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
    press(app, KeyCode::Enter, now + BURST_GAP);
    app.handle(AppInput::Tick(now + BURST_GAP * 2))
}

#[test]
fn paste_and_drop_offer_a_choice_without_putting_the_directory_in_history() {
    for path in [
        "/folder/a.pdf",
        r"C:\folder\a.xlsx",
        "'file:///folder/a%20b.jpg' ",
    ] {
        let mut app = app();
        assert!(app.handle(AppInput::Paste(path.into())).is_empty());
        assert!(app.input.is_empty());
        assert!(!format!("{:?}", dialog_lines(&app, 80, 15)).contains("folder"));
        let fx = accept(&mut app);
        assert!(matches!(
            &fx[..],
            [AppEffect::Host(HostRequest::FilesForMessage(
                FileRequest::Command(FileCommand::Add(_))
            ))]
        ));
        assert!(app.input.history().is_empty());
    }
    let mut app = app();
    let path = r"C:\folder\a.pdf";
    assert!(enter(&mut app, path).is_empty());
    assert!(app.input.history().is_empty());
    let now = show(&mut app);
    press(&mut app, KeyCode::Enter, now);
    app.handle(AppInput::Tick(now + BURST_GAP));
    assert_eq!(app.input.text(), path);
    assert!(
        enter(&mut app, path).contains(&AppEffect::SendOp(Op::UserInput { text: path.into() }))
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
        press(&mut ui, KeyCode::Enter, now + BURST_GAP);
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
