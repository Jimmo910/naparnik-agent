//! What the ordinary console of Windows (`conhost.exe`) leaves to the program.
//!
//! **Marks.** It shows a box for a character its font lacks ([`old_font`], `crate::marks`).
//!
//! **Paste.** It pastes on Ctrl+V and Shift+Insert only while `ENABLE_PROCESSED_INPUT` is on
//! (`ShouldTakeOverKeyboardShortcuts` in
//! <https://github.com/microsoft/terminal/blob/main/src/host/input.cpp>); raw mode switches it off, and the
//! program gets the keys. A terminal that pastes by itself (Windows Terminal) keeps them, so a key that
//! has come means nothing was pasted: the clipboard is read here, and its text goes the way of every
//! other paste. In a remote session the clipboard is not the user's.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use naparnik_core::config::EnvSource;

use crate::app::{App, AppInput};

/// Set by the terminals of Windows that take a character from another font when their own lacks it: Windows
/// Terminal; VS Code, WezTerm, mintty and others; the terminals with a `TERM`; the IDEs of JetBrains;
/// Alacritty.
const TERMINALS: [&str; 5] = [
    "WT_SESSION",
    "TERM_PROGRAM",
    "TERM",
    "TERMINAL_EMULATOR",
    "ALACRITTY_WINDOW_ID",
];

/// The text of the clipboard; `None`: it cannot be read now.
pub(super) type ReadClipboard = fn() -> Option<String>;

fn is_set(env: &dyn EnvSource, name: &str) -> bool {
    env.var(name).is_some_and(|value| !value.is_empty())
}

/// Whether the font of this terminal may lack marks.
pub(super) fn old_font(env: &dyn EnvSource) -> bool {
    #[cfg(windows)]
    let own_window = naparnik_winsandbox::in_console_window();
    #[cfg(not(windows))]
    let own_window = false;
    lacks_marks(cfg!(windows), own_window, env)
}

/// On Windows: the console draws its own window, or nothing says which terminal it is. The window comes
/// first: a console started from another terminal inherits its variables.
fn lacks_marks(windows: bool, own_window: bool, env: &dyn EnvSource) -> bool {
    windows && (own_window || !TERMINALS.iter().any(|name| is_set(env, name)))
}

/// How to read the clipboard on Ctrl+V; `None`: this is not for the program to do.
pub(super) fn clipboard(env: &dyn EnvSource) -> Option<ReadClipboard> {
    #[cfg(windows)]
    let read: Option<ReadClipboard> = Some(naparnik_winsandbox::clipboard_text);
    #[cfg(not(windows))]
    let read: Option<ReadClipboard> = None;
    read.filter(|_| !is_remote(env))
}

fn is_remote(env: &dyn EnvSource) -> bool {
    is_set(env, "SSH_CONNECTION") || is_set(env, "SSH_TTY")
}

/// Ctrl+V or Shift+Insert as the paste it asks for; any other input, and a key the user gave to an action,
/// as it is.
pub(super) fn with_paste(input: AppInput, app: &App, read: Option<ReadClipboard>) -> AppInput {
    let AppInput::Key(key, _) = input else {
        return input;
    };
    let asked = asks_to_paste(key) && !app.has_action(key);
    let pasted = read.filter(|_| asked).and_then(|read| read());
    pasted.map_or(input, AppInput::Paste)
}

fn asks_to_paste(key: KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && match key.code {
            KeyCode::Char('v' | 'V') => key.modifiers == KeyModifiers::CONTROL,
            KeyCode::Insert => key.modifiers == KeyModifiers::SHIFT,
            _ => false,
        }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Instant;

    use crossterm::event::Event as TermEvent;
    use naparnik_core::config::{PermissionMode, read_keys};
    use naparnik_core::protocol::{ApprovalKind, Event, Op, Risk};

    use super::*;
    use crate::app::AppEffect;
    use crate::terminal::{TuiOptions, app_input};

    const CTRL: KeyModifiers = KeyModifiers::CONTROL;
    const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
    const COPIED: ReadClipboard = || Some("@docs:a\r\ny".to_owned());

    fn env(names: &[&str]) -> HashMap<String, String> {
        let set = |name: &&str| ((*name).to_owned(), "1".to_owned());
        names.iter().map(set).collect()
    }

    fn app() -> App {
        TuiOptions::from_env(PermissionMode::Ask, true).app()
    }

    /// The key as it comes from the terminal, with the clipboard `read`.
    fn press(
        app: &mut App,
        code: KeyCode,
        modifiers: KeyModifiers,
        read: Option<ReadClipboard>,
    ) -> Vec<AppEffect> {
        let key = TermEvent::Key(KeyEvent::new(code, modifiers));
        let input = app_input(key, Instant::now()).unwrap();
        let input = with_paste(input, app, read);
        app.handle(input)
    }

    #[test]
    fn the_console_and_an_unknown_terminal_of_windows_get_the_marks_of_old_fonts() {
        for name in TERMINALS {
            assert!(!lacks_marks(true, false, &env(&[name])), "{name}");
            // A console started from that terminal.
            assert!(lacks_marks(true, true, &env(&[name])), "{name}");
        }
        assert!(lacks_marks(true, true, &env(&[])));
        assert!(lacks_marks(true, false, &env(&[])));
        let empty = HashMap::from([("WT_SESSION".to_owned(), String::new())]);
        assert!(lacks_marks(true, false, &empty));
        assert!(!lacks_marks(false, false, &env(&[])));
    }

    #[test]
    fn a_remote_session_has_no_clipboard_of_the_user() {
        assert!(clipboard(&env(&["SSH_CONNECTION"])).is_none());
        assert!(clipboard(&env(&["SSH_TTY"])).is_none());
        assert_eq!(clipboard(&env(&[])).is_some(), cfg!(windows));
    }

    #[test]
    fn the_keys_of_a_paste_put_the_clipboard_into_the_field_as_pasted() {
        let v = KeyCode::Char('v');
        for (code, modifiers) in [
            (v, CTRL),
            (KeyCode::Char('V'), CTRL),
            // The same key with the Russian layout, and as a raw character.
            (KeyCode::Char('м'), CTRL),
            (KeyCode::Char('\u{16}'), KeyModifiers::NONE),
            (KeyCode::Insert, SHIFT),
        ] {
            let mut app = app();
            press(&mut app, code, modifiers, Some(COPIED));
            assert_eq!(app.input.text(), "@docs:a\ny", "{code:?}");
            // Pasted, not typed: the mention in it names nothing.
            let fx = press(&mut app, KeyCode::Enter, KeyModifiers::NONE, Some(COPIED));
            let words = fx.iter().find_map(|fx| match fx {
                AppEffect::SendOp(Op::Typed { words }) => Some(words.as_str()),
                _ => None,
            });
            assert!(words.is_some_and(|w| !w.contains('@')), "{code:?}: {fx:?}");
        }
        for (code, modifiers, read) in [
            (v, CTRL, None),
            (v, CTRL, Some((|| None) as ReadClipboard)),
            (v, CTRL | KeyModifiers::ALT, Some(COPIED)),
            (KeyCode::Insert, KeyModifiers::NONE, Some(COPIED)),
            (KeyCode::Char('b'), CTRL, Some(COPIED)),
        ] {
            let mut app = app();
            press(&mut app, code, modifiers, read);
            assert!(!app.input.text().contains("docs"), "{code:?} {modifiers:?}");
        }
    }

    #[test]
    fn a_paste_by_key_does_not_answer_a_question() {
        let mut app = app();
        app.handle(AppInput::Engine(Event::ApprovalRequested {
            request_id: 1,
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
        let yes: ReadClipboard = || Some("y".to_owned());
        let fx = press(&mut app, KeyCode::Char('v'), CTRL, Some(yes));
        assert!(fx.is_empty(), "{fx:?}");
        assert!(app.approval.is_some());
        assert_eq!(app.input.text(), "");
    }

    #[test]
    fn a_key_given_to_an_action_stays_its_key() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("config.toml");
        std::fs::write(&file, "[keys]\neditor = \"ctrl+v\"\n").unwrap();
        let mut app = app();
        app.set_keys(read_keys(&file).0);
        let fx = press(&mut app, KeyCode::Char('v'), CTRL, Some(COPIED));
        let edits = |fx: &AppEffect| matches!(fx, AppEffect::Edit(_));
        assert!(fx.iter().any(edits), "{fx:?}");
        assert_eq!(app.input.text(), "");
    }
}
