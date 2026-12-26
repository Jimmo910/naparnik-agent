//! What the ordinary console of Windows (`conhost.exe`) leaves to the program.
//!
//! **Marks.** It shows a box for a character its font lacks ([`old_font`], `crate::marks`).
//!
//! **Paste.** It pastes on Ctrl+V and Shift+Insert only while `ENABLE_PROCESSED_INPUT` is on
//! (`ShouldTakeOverKeyboardShortcuts` in
//! <https://github.com/microsoft/terminal/blob/main/src/host/input.cpp>); raw mode switches it off, and the
//! program gets the keys. So the clipboard is read here ([`with_paste`]), and its text goes the way of every
//! other paste. Another terminal has its own keys for a paste, and in a remote session the clipboard is not
//! the user's: there the keys stay what they are.

use std::io;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use naparnik_core::config::EnvSource;

use crate::app::{App, AppInput, PasteProblem};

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

/// A larger text on the clipboard is not read. It takes two bytes there for most characters, so this is half a
/// million of them, more than the context of the model holds of most texts.
const LIMIT_MIB: usize = 1;

/// The text of the clipboard, empty when it has none; a text of more bytes than the limit is the error
/// [`io::ErrorKind::FileTooLarge`].
pub(super) type ReadClipboard = fn(usize) -> io::Result<String>;

/// Who shows the program, by the window of the console.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    /// The console itself, in its own window.
    Console,
    /// Another terminal, through a pseudo console.
    Terminal,
    /// The window does not tell.
    Unknown,
}

fn shown() -> Shown {
    #[cfg(windows)]
    let (own, pseudo) = (
        naparnik_winsandbox::in_console_window(),
        naparnik_winsandbox::in_pseudo_console(),
    );
    #[cfg(not(windows))]
    let (own, pseudo) = (false, false);
    if own {
        Shown::Console
    } else if pseudo {
        Shown::Terminal
    } else {
        Shown::Unknown
    }
}

fn is_set(env: &dyn EnvSource, name: &str) -> bool {
    env.var(name).is_some_and(|value| !value.is_empty())
}

fn is_remote(env: &dyn EnvSource) -> bool {
    is_set(env, "SSH_CONNECTION") || is_set(env, "SSH_TTY")
}

/// Whether the font of this terminal may lack marks.
pub(super) fn old_font(env: &dyn EnvSource) -> bool {
    cfg!(windows) && lacks_marks(shown(), env)
}

/// The window comes first: a console started from another terminal inherits its variables, and Windows
/// Terminal started by the system for a program sets none
/// (<https://github.com/microsoft/terminal/issues/13006>). The server of ssh has a pseudo console too, and
/// the terminal at the other end is not known.
fn lacks_marks(shown: Shown, env: &dyn EnvSource) -> bool {
    let named = TERMINALS.iter().any(|name| is_set(env, name));
    match shown {
        Shown::Console => true,
        Shown::Terminal => is_remote(env) && !named,
        Shown::Unknown => !named,
    }
}

/// How to read the clipboard on Ctrl+V; `None`: this is not for the program to do.
pub(super) fn clipboard(env: &dyn EnvSource) -> Option<ReadClipboard> {
    #[cfg(windows)]
    let read: Option<ReadClipboard> = Some(naparnik_winsandbox::clipboard_text);
    #[cfg(not(windows))]
    let read: Option<ReadClipboard> = None;
    read.filter(|_| pastes_here(shown(), env))
}

fn pastes_here(shown: Shown, env: &dyn EnvSource) -> bool {
    shown != Shown::Terminal && !is_remote(env)
}

/// Ctrl+V or Shift+Insert as the paste it asks for, or as why there is none; any other input, and a key the
/// user gave to an action, as it is.
pub(super) fn with_paste(input: AppInput, app: &App, read: Option<ReadClipboard>) -> AppInput {
    match (&input, read) {
        (AppInput::Key(key, at), Some(read)) if asks_to_paste(*key) && !app.has_action(*key) => {
            pasted(read(LIMIT_MIB << 20), *at)
        }
        _ => input,
    }
}

fn pasted(read: io::Result<String>, at: std::time::Instant) -> AppInput {
    AppInput::PasteFailed(match read {
        Ok(text) if text.is_empty() => PasteProblem::NoText,
        Ok(text) => return AppInput::Paste(text, at),
        Err(e) if e.kind() == io::ErrorKind::FileTooLarge => PasteProblem::TooLarge(LIMIT_MIB),
        Err(_) => PasteProblem::Busy,
    })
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
    use crate::text;

    const CTRL: KeyModifiers = KeyModifiers::CONTROL;
    const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
    const COPIED: ReadClipboard = |_| Ok("@docs:a\r\ny".to_owned());

    fn env(names: &[&str]) -> HashMap<String, String> {
        let set = |name: &&str| ((*name).to_owned(), "1".to_owned());
        names.iter().map(set).collect()
    }

    fn app() -> App {
        TuiOptions::from_env(PermissionMode::Ask, true).app()
    }

    fn with_question() -> App {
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
        app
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
    fn the_console_and_an_unknown_terminal_get_the_marks_of_old_fonts() {
        for name in TERMINALS {
            assert!(!lacks_marks(Shown::Unknown, &env(&[name])), "{name}");
            // A console started from that terminal.
            assert!(lacks_marks(Shown::Console, &env(&[name])), "{name}");
        }
        assert!(lacks_marks(Shown::Console, &env(&[])));
        assert!(lacks_marks(Shown::Unknown, &env(&[])));
        let empty = HashMap::from([("WT_SESSION".to_owned(), String::new())]);
        assert!(lacks_marks(Shown::Unknown, &empty));
    }

    /// Windows Terminal as the default terminal sets no variable.
    #[test]
    fn a_terminal_over_a_pseudo_console_keeps_its_marks_and_its_paste() {
        assert!(!lacks_marks(Shown::Terminal, &env(&[])));
        assert!(!pastes_here(Shown::Terminal, &env(&[])));
        // The server of ssh: the terminal is somewhere else.
        assert!(lacks_marks(Shown::Terminal, &env(&["SSH_CONNECTION"])));
        let named = env(&["SSH_CONNECTION", "TERM"]);
        assert!(!lacks_marks(Shown::Terminal, &named));
    }

    #[test]
    fn the_clipboard_is_read_in_the_console_but_not_in_a_remote_session() {
        for shown in [Shown::Console, Shown::Unknown] {
            assert!(pastes_here(shown, &env(&[])));
            assert!(!pastes_here(shown, &env(&["SSH_CONNECTION"])));
            assert!(!pastes_here(shown, &env(&["SSH_TTY"])));
        }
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
            let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            let fx = app.handle(AppInput::Key(enter, Instant::now() + crate::app::BURST_GAP));
            let words = fx.iter().find_map(|fx| match fx {
                AppEffect::SendOp(Op::Typed { words }) => Some(words.as_str()),
                _ => None,
            });
            assert!(words.is_some_and(|w| !w.contains('@')), "{code:?}: {fx:?}");
        }
        for (code, modifiers, read) in [
            (v, CTRL, None),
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
    fn a_paste_that_brings_nothing_says_why() {
        // The reader is told the limit and refuses by it.
        let large: ReadClipboard = |limit| {
            assert_eq!(limit, 1024 * 1024);
            Err(io::ErrorKind::FileTooLarge.into())
        };
        let busy: ReadClipboard = |_| Err(io::ErrorKind::ResourceBusy.into());
        let empty: ReadClipboard = |_| Ok(String::new());
        for (read, why) in [
            (large, text::paste_too_large(1)),
            (busy, text::PASTE_BUSY.to_owned()),
            (empty, text::PASTE_WITHOUT_TEXT.to_owned()),
        ] {
            for mut app in [app(), with_question()] {
                let fx = press(&mut app, KeyCode::Char('v'), CTRL, Some(read));
                let lines = fx.iter().filter_map(|fx| match fx {
                    AppEffect::InsertHistory(lines) => Some(lines),
                    _ => None,
                });
                let said: String = lines.flatten().map(ToString::to_string).collect();
                // Wrapped to the width of the screen.
                let plain = |text: &str| text.replace(' ', "");
                assert_eq!(plain(&said), plain(&why));
                assert_eq!(app.input.text(), "");
            }
        }
    }

    #[test]
    fn a_paste_by_key_does_not_answer_a_question() {
        let mut app = with_question();
        let yes: ReadClipboard = |_| Ok("y".to_owned());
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
