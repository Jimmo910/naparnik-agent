//! Background commands in the TUI ([`naparnik_core::background`]): Ctrl+B, what `/new` does with
//! them and the parts of the status line. `/ps` prints what the core says; the end of a command comes
//! as an ordinary notice of the engine.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::background::{Background, Moved};

use super::{App, AppEffect};
use crate::text;

impl App {
    /// The background commands of the session, again after a session switch.
    pub fn set_background(&mut self, background: Background) {
        self.background = background;
    }

    /// Ctrl+B while the turn waits for a command; otherwise the key is the input field's.
    pub(super) fn background_key(&mut self, key: KeyEvent, fx: &mut Vec<AppEffect>) -> bool {
        if (key.code, key.modifiers) != (KeyCode::Char('b'), KeyModifiers::CONTROL) {
            return false;
        }
        match self.background.move_current() {
            Moved::Nothing => return false,
            // The result of the call says so.
            Moved::Asked => {}
            Moved::Full => self.note(text::BACKGROUND_FULL, self.theme.warning(), fx),
        }
        true
    }

    /// A new conversation knows nothing of the commands: they end.
    pub(super) fn stop_background(&self, fx: &mut Vec<AppEffect>) {
        if let Some(notice) = self.background.stop_notice() {
            self.note(&notice, self.theme.dim(), fx);
        }
        self.background.stop_everything();
    }

    /// The keys the status line names during a turn.
    pub(super) fn turn_keys(&self) -> &'static str {
        if self.background.can_move() {
            text::STATUS_INTERRUPT_OR_MOVE
        } else {
            text::STATUS_INTERRUPT
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use naparnik_core::background::Job;
    use naparnik_core::config::PermissionMode;
    use naparnik_core::protocol::Event;

    use super::*;
    use crate::app::draw::status_line;
    use crate::app::{AppInput, AppOptions};

    fn app(background: &Background) -> App {
        let mut app = App::new(AppOptions {
            width: 200,
            height: 20,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.set_background(background.clone());
        app
    }

    fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) -> Vec<AppEffect> {
        let key = KeyEvent::new(code, modifiers);
        let effects = app.handle(AppInput::Key(key, Instant::now()));
        app.last_key = None;
        effects
    }

    fn enter(app: &mut App, command: &str) -> String {
        app.input.set_text(command);
        // Closes the list of commands.
        app.input
            .handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        let effects = press(app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.input.is_empty(), "{command} was not taken");
        printed(&effects)
    }

    fn printed(effects: &[AppEffect]) -> String {
        let mut out = String::new();
        for effect in effects {
            if let AppEffect::InsertHistory(lines) = effect {
                for line in lines {
                    out.push_str(&line.to_string());
                    out.push('\n');
                }
            }
        }
        out
    }

    fn status(app: &App) -> String {
        status_line(app, 200).to_string()
    }

    #[test]
    fn ctrl_b_moves_the_running_command_and_is_otherwise_a_key_of_the_field() {
        let background = Background::default();
        let mut app = app(&background);
        app.input.set_text("ab");
        press(&mut app, KeyCode::Char('b'), KeyModifiers::CONTROL);
        press(&mut app, KeyCode::Char('X'), KeyModifiers::SHIFT);
        assert_eq!(app.input.text(), "aXb");

        app.handle(AppInput::Engine(Event::TurnStarted));
        assert!(!status(&app).contains("Ctrl+B"), "{}", status(&app));
        let current = background.foreground();
        assert!(status(&app).contains("Ctrl+B - в фон"), "{}", status(&app));
        press(&mut app, KeyCode::Char('b'), KeyModifiers::CONTROL);
        assert!(!background.can_move(), "the command was asked to move");
        assert_eq!(app.input.text(), "aXb");
        press(&mut app, KeyCode::Char('Y'), KeyModifiers::SHIFT);
        assert_eq!(app.input.text(), "aXYb", "the cursor stayed");
        drop(current);
    }

    #[test]
    fn ps_works_during_a_turn_and_new_stops_the_commands() {
        let background = Background::default();
        let mut app = app(&background);
        assert!(!status(&app).contains("в фоне"));
        let job = Job::new("npm run dev", Instant::now());
        background.add(&job).unwrap();
        assert!(status(&app).contains(" · в фоне: 1"), "{}", status(&app));
        app.handle(AppInput::Engine(Event::TurnStarted));
        assert!(enter(&mut app, "/ps").contains("npm run dev"));
        assert!(!job.stop_token().is_cancelled());
        app.handle(AppInput::Engine(Event::TurnInterrupted));
        let said = enter(&mut app, "/new");
        assert!(said.contains("Фоновые команды остановлены: 1."), "{said}");
        assert!(job.stop_token().is_cancelled());
        assert!(!status(&app).contains("в фоне"));
        assert!(!enter(&mut app, "/new").contains("остановлены"));
    }
}
