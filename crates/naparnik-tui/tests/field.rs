#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The input field in the app: `!` commands, the history search and the external editor (with
//! the Russian layout on too), big pastes typed as keys, Ctrl+C and Up.

use std::time::{Duration, Instant};

use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{CallStatus, Event, Op, ToolKind};
use naparnik_tui::app::wanted_rows;
use naparnik_tui::terminal::app_input;
use naparnik_tui::{App, AppEffect, AppInput, AppOptions, draw};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

struct Ui {
    app: App,
    at: Instant,
}

impl Ui {
    fn new() -> Self {
        let app = App::new(AppOptions {
            width: 80,
            height: 30,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        Self {
            app,
            at: Instant::now(),
        }
    }

    /// A key `after` the one before, as the terminal reports it.
    fn key_after(&mut self, after: Duration, code: KeyCode, mods: KeyModifiers) -> Vec<AppEffect> {
        self.at += after;
        let event = TermEvent::Key(KeyEvent::new(code, mods));
        self.app.handle(app_input(event, self.at).unwrap())
    }

    fn key(&mut self, code: KeyCode) -> Vec<AppEffect> {
        self.key_after(Duration::from_millis(100), code, KeyModifiers::NONE)
    }

    fn ctrl(&mut self, c: char) -> Vec<AppEffect> {
        let code = KeyCode::Char(c);
        self.key_after(Duration::from_millis(100), code, KeyModifiers::CONTROL)
    }

    fn typed(&mut self, text: &str) {
        for c in text.chars() {
            self.key(KeyCode::Char(c));
        }
    }

    fn send(&mut self, text: &str) -> Vec<AppEffect> {
        self.typed(text);
        self.key(KeyCode::Enter)
    }

    fn event(&mut self, event: Event) -> Vec<AppEffect> {
        self.app.handle(AppInput::Engine(event))
    }

    fn screen(&self) -> String {
        let height = wanted_rows(&self.app, 30);
        let mut terminal = Terminal::new(TestBackend::new(80, height)).unwrap();
        terminal.draw(|f| draw(&self.app, f)).unwrap();
        let buffer = terminal.backend().buffer();
        let width = usize::from(buffer.area.width);
        buffer
            .content
            .chunks(width)
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn ops(effects: &[AppEffect]) -> Vec<Op> {
    effects
        .iter()
        .filter_map(|e| match e {
            AppEffect::SendOp(op) => Some(op.clone()),
            _ => None,
        })
        .collect()
}

fn history(effects: &[AppEffect]) -> String {
    effects
        .iter()
        .filter_map(|e| match e {
            AppEffect::InsertHistory(lines) => Some(lines),
            _ => None,
        })
        .flatten()
        .map(|line| {
            line.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn command(command: &str) -> Op {
    Op::UserCommand {
        command: command.to_owned(),
    }
}

#[test]
fn an_exclamation_mark_first_runs_a_command_and_anywhere_else_is_text() {
    let mut ui = Ui::new();
    let fx = ui.send("!git status");
    assert_eq!(ops(&fx), [command("git status")]);
    assert!(!history(&fx).contains('›'), "{fx:?}");
    for text in [" !ls", "скажи !ls"] {
        let fx = ui.send(text);
        let sent = Op::UserInput {
            text: text.to_owned(),
        };
        assert_eq!(ops(&fx), [sent]);
    }
    let fx = ui.send("!");
    assert!(ops(&fx).is_empty());
    assert!(history(&fx).contains("после ! напишите команду"), "{fx:?}");
}

#[test]
fn a_running_command_shows_its_output_esc_stops_it_and_the_whole_result_stays() {
    let mut ui = Ui::new();
    ui.event(Event::TurnStarted);
    ui.event(Event::ToolCallStarted {
        call_id: "user-1".into(),
        name: "!".into(),
        summary: "make".into(),
        kind: ToolKind::Client,
    });
    ui.event(Event::ToolOutputDelta {
        call_id: "user-1".into(),
        text: "сборка идёт\n".into(),
    });
    let screen = ui.screen();
    assert!(screen.contains("! make"), "{screen}");
    assert!(screen.contains("сборка идёт"), "{screen}");
    assert!(screen.contains("выполняется…"), "{screen}");
    assert_eq!(ops(&ui.key(KeyCode::Esc)), [Op::Interrupt]);
    let output: Vec<String> = (1..=30).map(|i| format!("строка {i}")).collect();
    let fx = ui.event(Event::ToolCallFinished {
        call_id: "user-1".into(),
        status: CallStatus::Ok,
        output_preview: format!("exit code: 2\n{}\n10%\r100%", output.join("\n")),
        missing: false,
    });
    let shown = history(&fx);
    for part in ["exit code: 2", "строка 1\n", "строка 30", "100%"] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    assert!(!shown.contains("10%"), "{shown}");
}

#[test]
fn ctrl_g_asks_for_the_editor_with_the_whole_text_but_not_during_a_turn() {
    // Ctrl+п is Ctrl+G with the Russian layout on.
    for key in ['g', 'п'] {
        let mut ui = Ui::new();
        let paste = ["x"; 12].join("\n");
        ui.app.handle(AppInput::Paste(paste.clone()));
        assert_eq!(ui.app.input.text(), "[вставка 1, 12 строк]");
        let fx = ui.ctrl(key);
        assert!(fx.contains(&AppEffect::Edit(paste)), "{fx:?}");
        ui.event(Event::TurnStarted);
        let fx = ui.ctrl(key);
        assert!(!fx.iter().any(|e| matches!(e, AppEffect::Edit(_))));
        assert!(
            history(&fx).contains("редактор сейчас открыть нельзя"),
            "{fx:?}"
        );
    }
}

#[test]
fn ctrl_r_takes_a_match_into_the_field_also_during_a_turn() {
    for key in ['r', 'к'] {
        let mut ui = Ui::new();
        ui.send("собери проект");
        ui.send("покажи тесты");
        ui.event(Event::TurnStarted);
        ui.ctrl(key);
        ui.typed("соб");
        assert!(
            ui.screen().contains("Поиск в истории: соб"),
            "{}",
            ui.screen()
        );
        let fx = ui.key(KeyCode::Enter);
        assert!(ops(&fx).is_empty(), "{fx:?}");
        assert!(history(&fx).is_empty(), "no \"busy\": {fx:?}");
        assert_eq!(ui.app.input.text(), "собери проект");
        ui.ctrl(key);
        ui.typed("покажи");
        let fx = ui.key(KeyCode::Esc);
        assert!(ops(&fx).is_empty(), "Esc closes the search only: {fx:?}");
        assert_eq!(ui.app.input.text(), "собери проект");
    }
}

#[test]
fn a_paste_typed_as_keys_becomes_a_placeholder_after_a_pause() {
    let mut ui = Ui::new();
    let fast = Duration::from_millis(1);
    let lines = vec!["код"; 40].join("\n");
    for c in lines.chars() {
        let code = if c == '\n' {
            KeyCode::Enter
        } else {
            KeyCode::Char(c)
        };
        let fx = ui.key_after(fast, code, KeyModifiers::NONE);
        assert!(ops(&fx).is_empty());
    }
    // A tick that is not later than the gap changes nothing.
    ui.app.handle(AppInput::Tick(ui.at + fast));
    assert!(ui.app.input.text().contains("код"));
    ui.app
        .handle(AppInput::Tick(ui.at + Duration::from_millis(100)));
    assert_eq!(ui.app.input.text(), "[вставка 1, 40 строк]");
    assert!(ops(&ui.key(KeyCode::Enter)).is_empty());
    let fx = ui.key_after(
        Duration::from_millis(500),
        KeyCode::Enter,
        KeyModifiers::NONE,
    );
    assert_eq!(ops(&fx), [Op::UserInput { text: lines }]);
}

#[test]
fn up_brings_back_what_ctrl_c_cleared() {
    let mut ui = Ui::new();
    ui.typed("почти готовое сообщение");
    ui.ctrl('c');
    assert!(ui.app.input.is_empty());
    ui.key(KeyCode::Up);
    assert_eq!(ui.app.input.text(), "почти готовое сообщение");
}
