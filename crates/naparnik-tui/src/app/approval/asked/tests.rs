use std::time::{Duration, Instant};

use naparnik_core::config::PermissionMode;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::*;
use crate::app::{ANSWER_DELAY, ANSWER_GAP, AppInput, AppOptions, draw};

const WIDTH: u16 = 70;

/// The app with a question on the screen, and the time of the last input.
struct Ui {
    app: App,
    at: Instant,
    height: u16,
}

impl Ui {
    fn asked(question: UserQuestion, height: u16) -> Self {
        let mut app = App::new(AppOptions {
            width: WIDTH,
            height,
            no_color: true,
            mode: PermissionMode::Plan,
            trusted: true,
        });
        app.set_adaptive_screen(true);
        app.handle(AppInput::Engine(Event::TurnStarted));
        app.handle(AppInput::Engine(Event::Question {
            request_id: 7,
            call_id: None,
            question,
        }));
        let at = Instant::now();
        let mut ui = Self { app, at, height };
        ui.screen();
        ui.app.handle(AppInput::Tick(at));
        ui
    }

    /// The question has been on the screen long enough.
    fn settled(question: UserQuestion, height: u16) -> Self {
        let mut ui = Self::asked(question, height);
        ui.at += ANSWER_DELAY;
        ui
    }

    fn screen(&self) -> String {
        let mut term = Terminal::new(TestBackend::new(WIDTH, self.height)).unwrap();
        term.draw(|f| draw(&self.app, f)).unwrap();
        let cells = term.backend().buffer().content();
        cells
            .chunks(usize::from(WIDTH))
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .map(|row| format!("{}\n", row.trim_end()))
            .collect()
    }

    /// A key, a frame and the tick that sends an answer.
    fn press(&mut self, code: KeyCode) -> Vec<AppEffect> {
        self.at += if code == KeyCode::Enter {
            ANSWER_DELAY
        } else {
            ANSWER_GAP
        };
        let key = KeyEvent::new(code, KeyModifiers::NONE);
        let mut fx = self.app.handle(AppInput::Key(key, self.at));
        self.screen();
        self.at += Duration::from_millis(200);
        fx.extend(self.app.handle(AppInput::Tick(self.at)));
        fx
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            assert!(self.press(KeyCode::Char(c)).is_empty(), "{c}");
        }
    }
}

fn plan(text: &str) -> UserQuestion {
    UserQuestion::Plan { plan: text.into() }
}

fn choice() -> UserQuestion {
    let option = |label: &str, description: &str| QuestionOption {
        label: label.into(),
        description: description.into(),
    };
    UserQuestion::Choice {
        question: "Какую базу взять?".into(),
        options: vec![
            option("SQLite", "один файл, без сервера"),
            option("Postgres", "нужен сервер"),
        ],
    }
}

fn op(decision: Decision) -> AppEffect {
    AppEffect::SendOp(Op::Approval {
        request_id: 7,
        decision,
    })
}

fn approved(mode: PermissionMode) -> AppEffect {
    op(Decision::ApprovePlan { mode })
}

#[test]
fn a_question_wraps_after_the_last_whole_word_beside_the_bar() {
    let width = 12 + u16::try_from(Span::raw(BAR).width()).unwrap();
    let rows = body_lines(&choice(), width, Theme::default());
    assert_eq!(rows[0].to_string(), format!("{BAR}Какую базу"));
    assert_eq!(rows[1].to_string(), format!("{BAR}взять?"));
}

#[test]
fn a_plan_is_approved_with_a_digit_or_enter_and_the_mode_follows() {
    let down = [KeyCode::Down, KeyCode::Down, KeyCode::Enter];
    // The key of `j` with the Russian layout.
    let russian = [KeyCode::Char('о'), KeyCode::Enter];
    for (keys, mode) in [
        (&[KeyCode::Char('1')][..], PermissionMode::Ask),
        (&[KeyCode::Char('2')], PermissionMode::AutoEdit),
        (&down, PermissionMode::AutoEdit),
        (&russian, PermissionMode::Ask),
    ] {
        let mut ui = Ui::settled(plan("# Шаги\n\n1. **Создать** файл"), 24);
        let screen = ui.screen();
        for text in [
            "План от модели. Выполнить его?\n│ ",
            "Создать файл\n",
            "  1. Выполнить, спрашивая о правках (режим ask)\n",
            "  2. Выполнить, правки без вопросов (режим auto-edit)\n",
            "  3. Доработать: написать, что изменить\n",
            "Esc - остаться в режиме plan и остановиться\n",
            "ждёт ответа",
        ] {
            assert!(screen.contains(text), "{text:?} not in\n{screen}");
        }
        assert!(!screen.contains("**"), "{screen}");
        assert!(!screen.contains("Разрешить"), "{screen}");
        let fx: Vec<AppEffect> = keys.iter().flat_map(|k| ui.press(*k)).collect();
        assert_eq!(fx.last(), Some(&approved(mode)), "{keys:?}");
        // The plan stays in the dialogue.
        let kept = |e: &AppEffect| matches!(e, AppEffect::InsertMarkdown(t) if t.contains("Шаги"));
        assert!(fx.iter().any(kept), "{fx:?}");
        assert_eq!(ui.app.status.mode, mode);
        assert!(ui.app.approval.is_none());
        assert!(ui.screen().contains(&format!("режим: {mode}")));
    }
}

/// The keys of the permission dialog approve nothing, nor does a key that was on its way when the
/// window opened.
#[test]
fn a_plan_is_not_approved_by_yes_or_by_an_early_key() {
    let mut ui = Ui::asked(plan("1. x"), 24);
    assert!(ui.press(KeyCode::Char('1')).is_empty());
    ui.at += ANSWER_DELAY;
    for key in ['y', 'н', 'a', 'ф', 'n', 'т', '0', '4'] {
        assert!(ui.press(KeyCode::Char(key)).is_empty(), "{key}");
    }
    assert!(
        ui.press(KeyCode::Enter).is_empty(),
        "nothing is highlighted"
    );
    assert!(ui.app.approval.is_some());
    assert_eq!(ui.app.status.mode, PermissionMode::Plan);
}

/// Enter after a paste approves nothing, a letter at its end highlights nothing; the arrows do.
#[test]
fn a_plan_is_not_approved_by_enter_after_a_paste() {
    let mut ui = Ui::settled(plan("1. x"), 24);
    assert!(ui.press(KeyCode::Down).is_empty());
    let paste = AppInput::Paste("ещё одно\n".into());
    assert!(ui.app.handle(paste).is_empty());
    assert!(ui.screen().contains(text::TEXT_REFUSED), "{}", ui.screen());
    for key in [KeyCode::Enter, KeyCode::Char('о'), KeyCode::Enter] {
        assert!(ui.press(key).is_empty(), "{key:?}");
    }
    assert!(ui.press(KeyCode::Down).is_empty());
    let fx = ui.press(KeyCode::Enter);
    assert_eq!(fx.last(), Some(&approved(PermissionMode::Ask)));
}

#[test]
fn esc_and_ctrl_c_stop_the_turn_in_plan() {
    let stop = AppEffect::SendOp(Op::Interrupt);
    let mut ui = Ui::settled(plan("1. x"), 24);
    assert_eq!(ui.press(KeyCode::Esc).last(), Some(&stop));
    assert!(ui.app.approval.is_none());
    assert_eq!(ui.app.status.mode, PermissionMode::Plan);

    let mut ui = Ui::settled(plan("1. x"), 24);
    let key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    let fx = ui.app.handle(AppInput::Key(key, ui.at + ANSWER_GAP));
    assert_eq!(fx.last(), Some(&stop));
    assert!(ui.app.approval.is_none());
}

#[test]
fn a_plan_goes_back_with_what_to_change() {
    let mut ui = Ui::settled(plan("1. x"), 24);
    assert!(ui.press(KeyCode::Char('3')).is_empty());
    assert!(ui.screen().contains("Что изменить: ▏"), "{}", ui.screen());
    assert!(ui.press(KeyCode::Enter).is_empty(), "nothing is typed");
    // Back to the rows, and again into the field by Tab.
    assert!(ui.press(KeyCode::Esc).is_empty());
    assert!(!ui.screen().contains("Что изменить: ▏"));
    assert!(ui.press(KeyCode::Tab).is_empty());
    ui.type_text("1 н короче");
    let fx = ui.press(KeyCode::Enter);
    let comment = Some("1 н короче".to_owned());
    assert_eq!(fx.last(), Some(&op(Decision::Deny { comment })));
    assert_eq!(ui.app.status.mode, PermissionMode::Plan);
}

#[test]
fn a_long_revision_request_stays_editable_and_keeps_the_hidden_prefix() {
    let mut ui = Ui::settled(plan("1. x"), 24);
    assert!(ui.press(KeyCode::Tab).is_empty());
    let paste = AppInput::Paste("界".repeat(2000));
    assert!(ui.app.handle(paste).is_empty());
    ui.screen();
    assert!(ui.press(KeyCode::Backspace).is_empty());
    let comment = Some("界".repeat(1999));
    let fx = ui.press(KeyCode::Enter);
    assert_eq!(fx.last(), Some(&op(Decision::Deny { comment })));
}

#[test]
fn an_unchanged_plan_is_rendered_once_across_ticks_and_frames() {
    use crate::markdown::WORK;

    WORK.with(|work| work.set(0));
    let mut ui = Ui::settled(plan("# Title\n\n- first\n- second"), 24);
    let initial = WORK.with(std::cell::Cell::get);
    assert!(initial > 0);
    for _ in 0..10 {
        ui.at += crate::terminal::TICK;
        ui.app.handle(AppInput::Tick(ui.at));
        ui.screen();
    }
    assert_eq!(WORK.with(std::cell::Cell::get), initial);
    let approval = ui.app.approval.as_ref().unwrap();
    approval.dialog(WIDTH / 2, ui.app.theme, 20);
    assert!(WORK.with(std::cell::Cell::get) > initial);
}

#[test]
fn a_long_plan_scrolls_and_may_be_answered_from_any_place() {
    let steps: Vec<String> = (1..=60).map(|n| format!("- шаг{n:02}")).collect();
    let mut ui = Ui::settled(plan(&steps.join("\n")), 30);
    let first = ui.screen();
    assert!(
        first.contains("шаг01") && !first.contains("шаг60"),
        "{first}"
    );
    assert!(first.contains("из 60; PgDn/PgUp - прокрутка\n"), "{first}");
    assert!(first.contains("  3. Доработать"), "{first}");
    assert!(ui.press(KeyCode::PageDown).is_empty());
    let second = ui.screen();
    assert!(!second.contains("шаг01"), "{second}");
    ui.app.wheel(false);
    assert_ne!(ui.screen(), second);
    let fx = ui.press(KeyCode::Char('1'));
    assert_eq!(fx.last(), Some(&approved(PermissionMode::Ask)));
}

#[test]
fn a_letter_and_line_ending_leave_the_model_question_open() {
    for letter in ['о', 'j', 'x'] {
        for gap in [40, 199] {
            for end in [
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL),
            ] {
                let mut ui = Ui::settled(choice(), 24);
                if letter == 'x' {
                    assert!(ui.press(KeyCode::Down).is_empty());
                }
                let key = KeyEvent::new(KeyCode::Char(letter), KeyModifiers::NONE);
                assert!(ui.app.handle(AppInput::Key(key, ui.at)).is_empty());
                assert!(ui.app.handle(AppInput::Tick(ui.at + ANSWER_GAP)).is_empty());
                ui.at += Duration::from_millis(gap);
                assert!(ui.app.handle(AppInput::Key(end, ui.at)).is_empty());
                assert!(
                    ui.app
                        .handle(AppInput::Tick(ui.at + ANSWER_DELAY))
                        .is_empty()
                );
                assert!(ui.screen().contains(text::TEXT_REFUSED));
                assert_eq!(ui.app.approval.as_ref().unwrap().selected, None);
            }
        }
    }
}

#[test]
fn the_model_question_warns_only_until_the_first_separate_digit() {
    let mut ui = Ui::settled(choice(), 24);
    for c in ['x', 'y'] {
        let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        assert!(ui.app.handle(AppInput::Key(key, ui.at)).is_empty());
    }
    let narrow = crate::app::dialog_lines(&ui.app, 40, 24);
    assert_eq!(
        narrow.last().unwrap().to_string(),
        "текст не принят · ответ со 2-го раза"
    );
    let warning = "текст не принят · Первое нажатие пропускается";
    assert!(ui.screen().contains(warning));
    ui.at += ANSWER_DELAY * 5;
    assert!(ui.press(KeyCode::Char('1')).is_empty());
    assert!(!ui.screen().contains(warning));
    assert!(ui.screen().contains(text::ANSWER_FIRST));
    let narrow = crate::app::dialog_lines(&ui.app, 40, 24);
    assert_eq!(
        narrow.last().unwrap().to_string(),
        "текст не принят · сначала ответьте"
    );
    let answer = Decision::Answer {
        text: "SQLite".into(),
    };
    assert_eq!(ui.press(KeyCode::Char('1')), [op(answer)]);
}

#[test]
fn slash_input_in_a_model_question_takes_priority_over_the_burst_hint() {
    let mut ui = Ui::settled(choice(), 24);
    for c in ['x', 'y', '/'] {
        let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        assert!(ui.app.handle(AppInput::Key(key, ui.at)).is_empty());
    }
    assert!(ui.screen().contains("нажмите Esc, затем ответьте"));
    assert!(ui.press(KeyCode::Esc).is_empty());
    assert!(ui.screen().contains(text::ANSWER_FIRST));
}

#[test]
fn a_model_choice_waits_for_the_digit_to_stand_alone() {
    for gap in [40, 199] {
        let mut ui = Ui::settled(choice(), 24);
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let digit = key(KeyCode::Char('1'));
        assert!(ui.app.handle(AppInput::Key(digit, ui.at)).is_empty());
        ui.at += Duration::from_millis(gap);
        assert!(ui.app.handle(AppInput::Tick(ui.at)).is_empty());
        assert!(
            ui.app
                .handle(AppInput::Key(key(KeyCode::Enter), ui.at))
                .is_empty()
        );
        assert!(
            ui.app
                .handle(AppInput::Tick(ui.at + ANSWER_DELAY))
                .is_empty()
        );
        assert!(ui.screen().contains(text::TEXT_REFUSED));
    }
}

#[test]
fn the_review_hint_fits_in_the_free_answer_key_row() {
    let mut ui = Ui::settled(choice(), 24);
    assert!(ui.press(KeyCode::Tab).is_empty());
    let question = choice();
    let rows = |ui: &Ui| {
        let prompt = ui.app.approval.as_ref().unwrap();
        prompt.tail(&question, 42, Theme::default(), false)
    };
    let usual = rows(&ui);
    for c in "hello".chars() {
        let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        assert!(ui.app.handle(AppInput::Key(key, ui.at)).is_empty());
    }
    assert!(ui.press(KeyCode::Enter).is_empty());
    let retry = rows(&ui);
    assert_eq!(retry.len(), usual.len());
    assert_eq!(retry.last().unwrap().to_string(), text::COMMENT_RETRY);
}

#[test]
fn a_single_fast_pair_in_a_free_answer_still_takes_one_enter() {
    let text = "abcdefghijklmnopqrst";
    for index in [9, 19] {
        for pair in [0, 15] {
            let mut ui = Ui::settled(choice(), 24);
            assert!(ui.press(KeyCode::Tab).is_empty());
            for (i, c) in text.chars().enumerate() {
                ui.at += Duration::from_millis(if i == index { pair } else { 80 });
                let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
                assert!(ui.app.handle(AppInput::Key(key, ui.at)).is_empty());
            }
            assert_eq!(
                ui.press(KeyCode::Enter),
                [op(Decision::Answer { text: text.into() })]
            );
        }
    }
}

#[test]
fn a_plan_revision_can_be_confirmed_without_retyping() {
    let mut ui = Ui::settled(plan("1. x"), 24);
    assert!(ui.press(KeyCode::Tab).is_empty());
    for c in "revise".chars() {
        let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        assert!(ui.app.handle(AppInput::Key(key, ui.at)).is_empty());
    }
    assert!(ui.press(KeyCode::Enter).is_empty());
    assert!(ui.screen().contains(text::COMMENT_RETRY));
    let comment = Some("revise".to_owned());
    assert_eq!(
        ui.press(KeyCode::Enter).last(),
        Some(&op(Decision::Deny { comment }))
    );
}

#[test]
fn free_text_keeps_line_breaks_after_fast_input_and_slow_continuations() {
    for (parts, expected) in [
        (vec!["abc\n\n"], "abc\n\n"),
        (vec!["a\nb\n\n"], "a\nb\n\n"),
        (vec!["ab", "c", "d"], "abcd"),
    ] {
        let mut ui = Ui::settled(choice(), 24);
        assert!(ui.press(KeyCode::Tab).is_empty());
        for part in parts {
            ui.at += Duration::from_millis(600);
            for c in part.chars() {
                let code = if c == '\n' {
                    KeyCode::Enter
                } else {
                    KeyCode::Char(c)
                };
                let key = KeyEvent::new(code, KeyModifiers::NONE);
                assert!(ui.app.handle(AppInput::Key(key, ui.at)).is_empty());
                assert!(ui.app.handle(AppInput::Tick(ui.at)).is_empty());
            }
            assert!(
                ui.app
                    .handle(AppInput::Tick(ui.at + Duration::from_millis(100)))
                    .is_empty()
            );
        }
        let prompt = ui.app.approval.as_ref().unwrap();
        assert_eq!(prompt.comment.as_deref(), Some(expected));
        assert!(ui.press(KeyCode::Enter).is_empty());
        assert!(ui.screen().contains(text::COMMENT_RETRY));
        let text = expected.replace('\n', " ").trim().to_owned();
        assert_eq!(ui.press(KeyCode::Enter), [op(Decision::Answer { text })]);
    }
}

#[test]
fn a_choice_is_answered_with_an_option_or_with_the_users_words() {
    let answer = |text: &str| op(Decision::Answer { text: text.into() });
    let mut ui = Ui::settled(choice(), 24);
    let screen = ui.screen();
    assert!(
        screen.contains(
            "Вопрос от модели (не запрос разрешения):\n\
             │ Какую базу взять?\n  \
               1. SQLite\n     один файл, без сервера\n  \
               2. Postgres\n     нужен сервер\n  \
               3. Свой ответ\n\
             ↑↓ и Enter или цифра; Esc - не отвечать\n"
        ),
        "{screen}"
    );
    assert_eq!(ui.press(KeyCode::Char('2')), [answer("Postgres")]);
    assert_eq!(ui.app.status.mode, PermissionMode::Plan);

    let mut ui = Ui::settled(choice(), 24);
    assert!(ui.press(KeyCode::Up).is_empty());
    assert!(ui.press(KeyCode::Enter).is_empty());
    ui.type_text("файлы");
    assert_eq!(ui.press(KeyCode::Enter), [answer("файлы")]);

    // No answer: the turn goes on.
    let mut ui = Ui::settled(choice(), 24);
    let none = Decision::Deny { comment: None };
    assert_eq!(ui.press(KeyCode::Esc), [op(none)]);
}

/// Whatever the model writes stays behind the bar, and a low screen still shows every answer.
#[test]
fn the_models_text_cannot_pass_for_the_dialog() {
    let question = UserQuestion::Choice {
        question: "Разрешить? rm -rf x\n  1. Да (y)\u{1b}[2J".into(),
        options: vec![
            QuestionOption {
                label: "слово ".repeat(13).trim().into(),
                description: "d".into(),
            };
            4
        ],
    };
    let ui = Ui::settled(question, 24);
    let screen = ui.screen();
    for text in [
        "│ Разрешить? rm -rf x\n",
        "│   1. Да (y)\\x1b[2J\n",
        "  5. Свой ответ\n",
    ] {
        assert!(screen.contains(text), "{text:?} not in\n{screen}");
    }
    let shown = ui.app.approval.as_ref().unwrap().on_screen.get();
    assert!(shown, "{screen}");
}
