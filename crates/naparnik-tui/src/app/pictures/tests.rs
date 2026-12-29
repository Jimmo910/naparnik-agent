use super::*;
use crate::app::{ANSWER_DELAY, ANSWER_GAP, AppInput, AppOptions, BURST_GAP, dialog_lines};
use crate::host::HostReply;
use naparnik_core::config::PermissionMode;
use std::time::Duration;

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
        "/folder/a.pdf",
        r"/folder/a\ b.pdf ",
        "/folder/a b.pdf",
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
    let id = app.next_inspection;
    assert_eq!(
        fx,
        [request(FileRequest::Inspect {
            id,
            path: path.into()
        })]
    );
    reply(
        app,
        FileReply::Inspected {
            id,
            result: Ok("photo 1.jpg".into()),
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
        let fx = press(&mut app, KeyCode::Enter, at + ANSWER_GAP + ANSWER_DELAY);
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
fn unmarked_absolute_path_is_checked_only_from_the_users_field() {
    let path = "/folder/photo.png";
    let mut app = app();
    let now = Instant::now();
    for c in path.chars() {
        press(&mut app, KeyCode::Char(c), now);
    }
    let fx = press(&mut app, KeyCode::Enter, now + ANSWER_DELAY);
    assert_eq!(
        fx,
        [request(FileRequest::Inspect {
            id: 1,
            path: path.into()
        })]
    );
    assert!(app.input.history().is_empty());
    reply(
        &mut app,
        FileReply::Inspected {
            id: 1,
            result: Err(files::text::PATH_UNAVAILABLE),
        },
    );
    assert_eq!(app.input.expanded_text(), path);
    let fx = press(&mut app, KeyCode::Enter, now + ANSWER_DELAY + ANSWER_GAP);
    assert!(fx.is_empty());
    assert_eq!(app.input.expanded_text(), path);
    let mut app = self::app();
    app.input.bring_back(&[path.into()]);
    let fx = press(&mut app, KeyCode::Enter, now);
    assert!(!fx.iter().any(|effect| matches!(effect, AppEffect::Host(_))));
}

#[test]
fn keep_only_applies_to_the_exact_unquoted_path() {
    for edit in [false, true] {
        let mut app = app();
        let path = "/folder/a.pdf";
        inspect(&mut app, path);
        let at = show(&mut app);
        press(&mut app, KeyCode::Enter, at);
        app.handle(AppInput::Tick(at + ANSWER_GAP));
        assert_eq!(app.input.expanded_text(), path);
        assert!(app.input.history().is_empty());
        if edit {
            app.input.set_text("/exit");
        }
        let fx = press(&mut app, KeyCode::Enter, at + ANSWER_GAP + ANSWER_DELAY);
        assert_eq!(fx.contains(&AppEffect::Quit), edit);
        assert_eq!(
            fx.contains(&AppEffect::SendOp(Op::UserInput { text: path.into() })),
            !edit
        );
    }
}

#[test]
fn kept_paths_wait_in_the_message_queue_and_commands_never_take_the_draft() {
    use naparnik_core::queue::{MessageQueue, Queued};

    let path = "/folder/image.pdf";
    for command in [None, Some("!echo ok"), Some("/exit")] {
        let mut app = app();
        let queue = MessageQueue::default();
        app.set_queue(queue.clone());
        inspect(&mut app, path);
        let at = show(&mut app);
        press(&mut app, KeyCode::Enter, at);
        assert!(app.handle(AppInput::Tick(at + ANSWER_GAP)).is_empty());
        if let Some(line) = command {
            mark(&mut app);
            app.input.set_text(line);
            let fx = press(&mut app, KeyCode::Enter, at + ANSWER_DELAY);
            assert!(fx.iter().any(|action| matches!(
                action,
                AppEffect::Quit | AppEffect::SendOp(Op::UserCommand { .. })
            )));
            assert!(!fx.iter().any(|action| matches!(
                action,
                AppEffect::Host(_) | AppEffect::SendOp(Op::UserInput { .. })
            )));
            assert_eq!(app.files.marks.len(), 1);
        } else {
            app.handle(AppInput::Engine(Event::TurnStarted));
            press(&mut app, KeyCode::Enter, at + ANSWER_GAP + ANSWER_DELAY);
            assert_eq!(queue.snapshot(), [Queued::Message(path.into())]);
        }
    }
}

#[test]
fn a_fast_message_and_a_stalled_enter_cannot_take_draft_files() {
    let at = Instant::now();
    for line in ["check", "/exit", "!x"] {
        let mut app = app();
        mark(&mut app);
        for ch in line.chars() {
            press(&mut app, KeyCode::Char(ch), at);
        }
        let hint = press(&mut app, KeyCode::Enter, at + ANSWER_DELAY);
        assert_eq!(app.input.text(), line);
        assert!(!hint.iter().any(|e| matches!(
            e,
            AppEffect::Host(_) | AppEffect::Quit | AppEffect::SendOp(_)
        )));
        assert_eq!(app.files.marks.len(), 1);
        assert!(!app.files.busy());
    }
}

#[test]
fn commands_prefixes_and_sentences_are_not_file_offers() {
    for value in [
        "/help",
        "/ex",
        "/attach",
        "/review /file.pdf",
        "/a.pdf /b.pdf",
        "/a.pdf\n",
        "/what docs/file.pdf",
        "/folder/in.csv сделай out.xlsx",
        "!open /file.pdf",
    ] {
        let mut app = app();
        assert!(
            app.handle(AppInput::Paste(value.to_owned())).is_empty(),
            "{value}"
        );
        assert_eq!(app.input.expanded_text(), value);
    }
}

#[test]
fn ordinary_text_and_commands_remain_in_history_with_no_offer_on_enter() {
    for line in [
        "~/in.csv сделай out.xlsx",
        r"C:\data\in.csv преобразуй в out.xlsx",
        "/my-command docs/spec.pdf",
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
                id: 1,
                result: (!more.is_empty())
                    .then(|| "first.pdf".into())
                    .ok_or(files::text::PATH_UNAVAILABLE),
            },
        );
        assert_eq!(app.input.expanded_text(), format!("{path}{more}"));
        assert!(!app.files.asking());
    }
}

#[test]
fn a_key_before_the_reply_keeps_both_parts() {
    let mut app = app();
    let path = "~/one.pdf";
    app.handle(AppInput::Paste(path.into()));
    press(&mut app, KeyCode::Char('!'), Instant::now());
    reply(
        &mut app,
        FileReply::Inspected {
            id: 1,
            result: Ok("one.pdf".into()),
        },
    );
    assert!(!app.files.asking());
    assert_eq!(app.input.expanded_text(), "~/one.pdf!");
}

#[test]
fn a_draft_path_is_checked_again_after_browsing_or_cancelling_search() {
    let path = "/folder/a.pdf";
    for search in [false, true] {
        let mut ui = app();
        ui.input.set_history(vec!["old".into()]);
        ui.handle(AppInput::Paste(path.into()));
        let at = Instant::now();
        if search {
            let key = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
            ui.handle(AppInput::Key(key, at));
            press(&mut ui, KeyCode::Char('o'), at + ANSWER_DELAY);
        } else {
            press(&mut ui, KeyCode::Up, at);
        }
        assert_eq!(ui.input.expanded_text(), "old");
        let back = if search { KeyCode::Esc } else { KeyCode::Down };
        press(&mut ui, back, at + ANSWER_DELAY * 2);
        assert_eq!(ui.input.expanded_text(), path);
        let fx = press(&mut ui, KeyCode::Enter, at + ANSWER_DELAY * 3);
        assert_eq!(
            fx,
            [request(FileRequest::Inspect {
                id: 2,
                path: path.into(),
            })]
        );
        reply(
            &mut ui,
            FileReply::Inspected {
                id: 2,
                result: Ok("a.pdf".into()),
            },
        );
        assert!(ui.files.asking());
    }
}

#[test]
fn a_sent_path_is_recalled_as_message_text() {
    let mut ui = app();
    let path = "~/one.pdf";
    inspect(&mut ui, path);
    let at = show(&mut ui);
    press(&mut ui, KeyCode::Esc, at);
    assert_eq!(ui.input.submit(), InputAction::Submit(path.into()));
    press(&mut ui, KeyCode::Up, at + ANSWER_DELAY * 2);
    assert_eq!(ui.input.expanded_text(), path);
    let fx = press(&mut ui, KeyCode::Enter, at + ANSWER_DELAY * 3);
    assert!(fx.contains(&AppEffect::SendOp(Op::UserInput { text: path.into() })));
}

#[test]
fn switching_sessions_preserves_both_pending_and_offered_pastes() {
    let path = "'~/a b.pdf' ";
    for offered in [false, true] {
        let mut app = app();
        mark(&mut app);
        if offered {
            inspect(&mut app, path);
            let at = show(&mut app);
            press(&mut app, KeyCode::Enter, at);
        } else {
            app.handle(AppInput::Paste(path.into()));
        }
        app.set_queue(Default::default());
        assert_eq!(app.input.expanded_text(), path);
        assert!(!app.files.busy());
        assert!(app.files.marks.is_empty());
        assert!(app.held.is_none());
    }
}

#[test]
fn a_new_question_keeps_the_focus_during_a_path_check() {
    let mut ui = app();
    let path = "~/docs/a.pdf";
    ui.handle(AppInput::Paste(path.into()));
    assert!(ui.files.inspecting());
    reply(&mut ui, FileReply::Question("Read?".into()));
    let found = FileReply::Inspected {
        id: 1,
        result: Ok("a.pdf".into()),
    };
    let fx = ui.handle(AppInput::Host(HostReply::FilesForMessage(found)));
    assert!(fx.is_empty());
    assert_eq!(dialog_lines(&ui, 80, 20)[0].to_string(), "Read?");
    assert_eq!(ui.input.expanded_text(), path);
}

#[test]
fn an_edited_path_gets_its_own_check_after_escape() {
    let mut ui = app();
    let path = r"C:\docs\a.png";
    inspect(&mut ui, path);
    let at = show(&mut ui);
    press(&mut ui, KeyCode::Esc, at);
    press(&mut ui, KeyCode::Backspace, at + ANSWER_GAP);
    press(&mut ui, KeyCode::Char('G'), at + ANSWER_GAP * 2);
    let edited = r"C:\docs\a.pnG";
    let check = |id| {
        request(FileRequest::Inspect {
            id,
            path: edited.into(),
        })
    };
    assert_eq!(
        press(&mut ui, KeyCode::Enter, at + ANSWER_DELAY),
        [check(2)]
    );
    press(&mut ui, KeyCode::Esc, at + ANSWER_DELAY * 2);
    assert_eq!(
        press(&mut ui, KeyCode::Enter, at + ANSWER_DELAY * 3),
        [check(3)]
    );
    let old = FileReply::Inspected {
        id: 2,
        result: Err(files::text::PATH_TIMEOUT),
    };
    assert!(
        ui.handle(AppInput::Host(HostReply::FilesForMessage(old)))
            .is_empty()
    );
    assert!(ui.files.inspecting());
    reply(
        &mut ui,
        FileReply::Inspected {
            id: 3,
            result: Ok("a.pnG".into()),
        },
    );
    assert!(ui.files.asking());
}

#[test]
fn returning_from_an_offer_or_a_consent_prompt_keeps_fast_input() {
    for consent in [false, true] {
        let mut ui = app();
        let path = "~/one.pdf";
        let at = Instant::now();
        for c in path.chars() {
            press(&mut ui, KeyCode::Char(c), at);
        }
        press(&mut ui, KeyCode::Enter, at + ANSWER_DELAY);
        reply(
            &mut ui,
            FileReply::Inspected {
                id: 1,
                result: Ok("one.pdf".into()),
            },
        );
        if consent {
            let shown = at + ANSWER_DELAY * 2;
            ui.handle(AppInput::Tick(shown));
            assert!(!dialog_lines(&ui, 100, 20).is_empty());
            let choose = shown + ANSWER_DELAY;
            press(&mut ui, KeyCode::Left, choose);
            press(&mut ui, KeyCode::Enter, choose + ANSWER_GAP);
            ui.handle(AppInput::Tick(choose + ANSWER_GAP * 2));
            reply(&mut ui, FileReply::Question("Read?".into()));
            press(&mut ui, KeyCode::Esc, choose + ANSWER_DELAY);
            reply(
                &mut ui,
                FileReply::Draft {
                    marks: vec![],
                    report: Err("cancelled".into()),
                },
            );
        } else {
            ui.set_queue(Default::default());
        }
        assert_eq!(ui.input.expanded_text(), path);
        press(&mut ui, KeyCode::Char('y'), at + ANSWER_DELAY * 5);
        let hint = press(&mut ui, KeyCode::Enter, at + ANSWER_DELAY * 6);
        assert!(format!("{hint:?}").contains("полсекунды"));
        assert_eq!(ui.input.expanded_text(), "~/one.pdfy");
    }
}

#[test]
fn an_offer_refuses_pasted_text_and_clears_the_selection_and_pending_answer() {
    let mut app = app();
    mark(&mut app);
    let path = "~/one.pdf";
    inspect(&mut app, path);
    let at = show(&mut app);
    press(&mut app, KeyCode::Left, at);
    press(&mut app, KeyCode::Enter, at + ANSWER_GAP);
    assert!(app.handle(AppInput::Paste("y\r\n".into())).is_empty());
    assert!(app.handle(AppInput::Tick(at + ANSWER_DELAY)).is_empty());
    assert!(app.files.asking());
    assert!(!app.files.question.as_ref().unwrap().allow);
    assert!(format!("{:?}", dialog_lines(&app, 80, 20)).contains(text::TEXT_REFUSED));
    press(&mut app, KeyCode::Esc, at + ANSWER_DELAY * 2);
    assert_eq!(app.input.expanded_text(), path);
    assert_eq!(app.files.marks.len(), 1);
    assert!(app.input.history().is_empty());
}

#[test]
fn a_refused_file_returns_the_original_paste_only_on_failure() {
    let path = "'file:///folder/photo%201.jpg' ";
    for (refusal, failed) in [(false, true), (true, true), (false, false)] {
        let mut app = app();
        inspect(&mut app, path);
        assert_eq!(
            accept(&mut app),
            [request(FileRequest::Command(FileCommand::attach(path)))]
        );
        if refusal {
            reply(&mut app, FileReply::Question("Read?".into()));
            let at = show(&mut app);
            assert_eq!(
                press(&mut app, KeyCode::Esc, at),
                [request(FileRequest::Answer(false))]
            );
        }
        if failed {
            reply(
                &mut app,
                FileReply::Draft {
                    marks: Vec::new(),
                    report: Err("cancelled".into()),
                },
            );
            assert_eq!(app.input.expanded_text(), path);
        } else {
            mark(&mut app);
            assert!(app.input.is_empty());
        }
        assert!(app.input.history().is_empty());
    }
}

#[test]
fn questions_keep_words_and_split_only_an_oversized_path() {
    let mut app = app();
    let path = "界".repeat(14);
    let question = format!("Разрешить загрузку файлов?\n\n{path}");
    reply(&mut app, FileReply::Question(question));
    let rows = dialog_lines(&app, 20, 12);
    assert_eq!(rows[0].to_string(), "Разрешить загрузку");
    assert_eq!(rows[1].to_string(), "файлов?");
    assert_eq!(rows[2].to_string(), "");
    assert_eq!(format!("{}{}", rows[3], rows[4]), path);
    assert!(rows[..5].iter().all(|line| line.width() <= 20));
}

#[test]
fn a_short_file_question_window_shows_how_to_continue_after_a_paste() {
    let mut ui = app();
    let body = "first\nsecond\nthird\nlast";
    reply(&mut ui, FileReply::Question(body.into()));
    let mut at = Instant::now();
    ui.handle(AppInput::Tick(at));
    assert!(ui.handle(AppInput::Paste("y\n".into())).is_empty());
    for _ in 0..2 {
        let wide = dialog_lines(&ui, 80, 5);
        assert!(wide.last().unwrap().to_string().contains(text::FILE_MORE));
        let rows = dialog_lines(&ui, 40, 5);
        assert!(rows.last().unwrap().width() <= 40);
        let hint = rows.last().unwrap().to_string();
        assert!(hint.contains("PgDn") && hint.contains("Esc"), "{hint}");
        assert!(hint.contains("текст не принят"), "{hint}");
        assert!(!hint.contains('←'));
        at += ANSWER_DELAY;
        assert!(press(&mut ui, KeyCode::PageDown, at).is_empty());
        ui.handle(AppInput::Tick(at));
    }
    let rows = dialog_lines(&ui, 40, 5);
    assert_eq!(rows[1].to_string(), "last");
    let hint = rows.last().unwrap();
    assert!(hint.width() <= 40);
    let hint = hint.to_string();
    assert!(hint.contains("← →") && hint.contains("Enter"), "{hint}");
    assert!(hint.contains("текст не принят"), "{hint}");
    let narrow = dialog_lines(&ui, 20, 5);
    let start: String = narrow
        .last()
        .unwrap()
        .to_string()
        .chars()
        .take(20)
        .collect();
    assert!(start.contains("← →") && start.contains("Enter"), "{start}");
    at += ANSWER_DELAY;
    assert!(press(&mut ui, KeyCode::Enter, at).is_empty());
    assert!(ui.handle(AppInput::Tick(at + ANSWER_GAP)).is_empty());
    at += ANSWER_DELAY;
    press(&mut ui, KeyCode::Left, at);
    press(&mut ui, KeyCode::Enter, at + ANSWER_GAP);
    let fx = ui.handle(AppInput::Tick(at + ANSWER_GAP * 2));
    assert!(fx.contains(&request(FileRequest::Answer(true))));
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
fn a_fast_file_command_waits_for_another_separate_enter() {
    let mut app = app();
    let line = "/attach scan.pdf";
    let at = Instant::now();
    for ch in line.chars() {
        assert!(press(&mut app, KeyCode::Char(ch), at).is_empty());
    }
    let fx = press(&mut app, KeyCode::Enter, at + ANSWER_DELAY);
    assert!(format!("{fx:?}").contains("Enter"));
    assert_eq!(app.input.expanded_text(), line);
    assert!(!app.files.busy());
    let fx = press(&mut app, KeyCode::Enter, at + ANSWER_DELAY * 2);
    assert_eq!(
        fx,
        [request(FileRequest::Command(FileCommand::Add(
            "scan.pdf".into()
        )))]
    );
    assert!(app.input.history().is_empty());
}

#[test]
fn a_fast_file_command_waits_for_the_delay_from_the_first_hint() {
    let mut app = app();
    let line = "/attach a.pdf";
    let at = Instant::now();
    for ch in line.chars() {
        press(&mut app, KeyCode::Char(ch), at);
    }
    let first = at + Duration::from_millis(60);
    let second = first + Duration::from_millis(10);
    for when in [first, second] {
        let fx = press(&mut app, KeyCode::Enter, when);
        if when == first {
            assert!(format!("{fx:?}").contains("Enter"));
        }
        assert!(!fx.iter().any(|e| matches!(e, AppEffect::Host(_))));
        assert_eq!(app.input.expanded_text(), line);
        assert!(!app.files.busy());
    }
    let fx = press(&mut app, KeyCode::Enter, first + ANSWER_DELAY);
    assert_eq!(
        fx,
        [request(FileRequest::Command(FileCommand::Add(
            "a.pdf".into()
        )))]
    );
}

#[test]
fn editing_a_fast_command_requires_a_new_confirmation() {
    let mut app = app();
    let at = Instant::now();
    for ch in "/attach a".chars() {
        press(&mut app, KeyCode::Char(ch), at);
    }
    press(&mut app, KeyCode::Enter, at + ANSWER_DELAY);
    app.handle(AppInput::Paste(".pdf".into()));
    press(&mut app, KeyCode::Enter, at + ANSWER_DELAY * 2);
    assert_eq!(app.input.expanded_text(), "/attach a.pdf");
    assert!(!app.files.busy());
    let early = at + ANSWER_DELAY * 3 - BURST_GAP;
    press(&mut app, KeyCode::Enter, early);
    assert_eq!(app.input.expanded_text(), "/attach a.pdf");
    assert!(!app.files.busy());
    let fx = press(&mut app, KeyCode::Enter, at + ANSWER_DELAY * 3);
    assert_eq!(
        fx,
        [request(FileRequest::Command(FileCommand::Add(
            "a.pdf".into()
        )))]
    );
}

#[test]
fn a_marked_paste_cannot_confirm_a_file_command_or_its_completion() {
    for line in [
        "/attach scan.pdf",
        "/detach all",
        "/attachments forget",
        "/att",
    ] {
        let mut app = app();
        app.handle(AppInput::Paste(line.into()));
        let mut at = Instant::now();
        for key in [KeyCode::Tab, KeyCode::Enter, KeyCode::Enter] {
            let fx = press(&mut app, key, at);
            assert!(
                !fx.iter()
                    .any(|e| matches!(e, AppEffect::Host(_) | AppEffect::SendOp(_)))
            );
            assert_eq!(app.input.expanded_text(), line);
            at += ANSWER_DELAY;
        }
    }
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
fn tabs_and_repeated_line_breaks_leave_upload_permission_open() {
    for gap in [40, 199] {
        for middle in [KeyCode::Enter, KeyCode::Tab] {
            let mut ui = app();
            reply(&mut ui, FileReply::Question("Store files?".into()));
            let mut at = show(&mut ui);
            assert!(press(&mut ui, KeyCode::Left, at).is_empty());
            for code in [KeyCode::Char('x'), middle, KeyCode::Enter] {
                at += Duration::from_millis(gap);
                assert!(press(&mut ui, code, at).is_empty());
                assert!(ui.held.is_none());
                assert!(ui.handle(AppInput::Tick(at + ANSWER_GAP)).is_empty());
            }
            assert!(ui.files.asking());
            assert!(ui.files.question.as_ref().unwrap().refused);
            at += ANSWER_GAP;
            assert!(press(&mut ui, KeyCode::Left, at).is_empty());
            assert!(press(&mut ui, KeyCode::Enter, at + ANSWER_GAP).is_empty());
            assert_eq!(
                ui.handle(AppInput::Tick(at + ANSWER_GAP * 2)),
                [request(FileRequest::Answer(true))]
            );
        }
    }
}

#[test]
fn one_separate_arrow_selects_the_answer_after_refused_text() {
    let mut ui = app();
    reply(&mut ui, FileReply::Question("Store files?".into()));
    let at = show(&mut ui);
    for key in [KeyCode::Char('a'), KeyCode::Char('b'), KeyCode::Enter] {
        assert!(press(&mut ui, key, at).is_empty());
    }
    assert!(format!("{:?}", dialog_lines(&ui, 80, 20)).contains(text::TEXT_REFUSED));
    let later = at + ANSWER_DELAY;
    assert!(press(&mut ui, KeyCode::Left, later).is_empty());
    assert!(ui.files.question.as_ref().unwrap().allow);
    assert!(press(&mut ui, KeyCode::Enter, later + ANSWER_GAP).is_empty());
    assert_eq!(
        ui.handle(AppInput::Tick(later + ANSWER_GAP * 2)),
        [request(FileRequest::Answer(true))]
    );
}

#[test]
fn neither_question_takes_pasted_text_or_defaults_to_yes() {
    for question in ["read outside", "store files"] {
        let mut ui = app();
        reply(&mut ui, FileReply::Question(question.into()));
        assert!(ui.handle(AppInput::Paste("да\ny\n".into())).is_empty());
        assert!(format!("{:?}", dialog_lines(&ui, 80, 20)).contains(text::TEXT_REFUSED));
        let now = show(&mut ui);
        press(&mut ui, KeyCode::Left, now);
        press(&mut ui, KeyCode::Enter, now + ANSWER_GAP);
        ui.handle(AppInput::Paste("\ny".into()));
        let fx = ui.handle(AppInput::Tick(now + ANSWER_DELAY));
        assert!(!fx.contains(&request(FileRequest::Answer(true))));
        press(&mut ui, KeyCode::Enter, now + ANSWER_DELAY);
        let fx = ui.handle(AppInput::Tick(now + ANSWER_DELAY * 2));
        assert!(fx.is_empty());
        assert!(format!("{:?}", dialog_lines(&ui, 80, 20)).contains(text::TEXT_REFUSED));
        let later = now + ANSWER_DELAY * 3;
        press(&mut ui, KeyCode::Right, later);
        press(&mut ui, KeyCode::Enter, later + ANSWER_GAP);
        let fx = ui.handle(AppInput::Tick(later + ANSWER_GAP * 2));
        assert!(fx.contains(&request(FileRequest::Answer(false))));
        let mut ui = app();
        reply(&mut ui, FileReply::Question(question.into()));
        assert!(accept(&mut ui).contains(&request(FileRequest::Answer(true))));
        let mut ui = app();
        reply(&mut ui, FileReply::Question(question.into()));
        let now = show(&mut ui);
        press(&mut ui, KeyCode::Char('y'), now);
        press(&mut ui, KeyCode::Enter, now);
        assert!(format!("{:?}", dialog_lines(&ui, 80, 20)).contains(text::TEXT_REFUSED));
        let later = now + ANSWER_DELAY;
        press(&mut ui, KeyCode::Left, later);
        assert!(ui.files.question.as_ref().unwrap().allow);
        press(&mut ui, KeyCode::Enter, later + ANSWER_GAP);
        let fx = ui.handle(AppInput::Tick(later + ANSWER_GAP * 2));
        assert!(fx.contains(&request(FileRequest::Answer(true))));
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
    let draft = FileReply::Draft {
        marks: vec!["[1. a.pdf · 90 Б]".into()],
        report: Ok(None),
    };
    let fx = app.handle(AppInput::Host(HostReply::FilesForMessage(draft)));
    assert!(format!("{fx:?}").contains("Черновик сохранён"));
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
