//! Pictures in the input field: the service does not take them, and the user is told so.
//! What reaches the program is an empty paste (the clipboard has no text: some terminals send it
//! for a picture), the path of a file dropped on the window, as a paste or, on Windows, as typed
//! keys, or `@path` in a message. The text itself is left as it is: a path may be meant as a path.
//! Whether the file is there and is a picture, the host finds out ([`HostRequest::Pictures`]).

use naparnik_core::slash::shell_command;

use super::{App, AppEffect};
use crate::host::HostRequest;
use crate::text;

const EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];
/// Most paths of one message the host is asked about.
const MAX_ASKED: usize = 8;

/// Why a key that asks for a paste pasted nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteProblem {
    NoText,
    /// More than this many MiB.
    TooLarge(usize),
    /// The clipboard cannot be read now.
    Busy,
}

impl App {
    /// Says why nothing was pasted. A window that takes no pastes says nothing.
    pub(super) fn paste_failed(&mut self, problem: PasteProblem, fx: &mut Vec<AppEffect>) {
        if self.dialog_open() && self.approval.is_none() {
            return;
        }
        let why = match problem {
            PasteProblem::NoText => text::PASTE_WITHOUT_TEXT.to_owned(),
            PasteProblem::TooLarge(mib) => text::paste_too_large(mib),
            PasteProblem::Busy => text::PASTE_BUSY.to_owned(),
        };
        self.note(&why, self.theme.warning(), fx);
    }

    /// A paste, and the note about a picture in it when it went to the input field.
    pub(super) fn paste_noted(&mut self, pasted: &str, fx: &mut Vec<AppEffect>) {
        let to_field = !self.dialog_open();
        self.paste(pasted);
        if !to_field {
            return;
        }
        if pasted.is_empty() {
            self.note(text::PASTE_WITHOUT_TEXT, self.theme.warning(), fx);
        }
        ask_host(full_path(pasted).into_iter().collect(), fx);
    }

    /// Sends the message of the field. A picture named in it is only a path for the model, and the
    /// user is told so: after an `@` that was typed, or as the whole message, which is what a dropped
    /// file leaves on Windows. A command is not a message.
    pub(super) fn submit_noted(&mut self, message: String, fx: &mut Vec<AppEffect>) {
        let typed = self.input.take_typed();
        let pictures = if self.parse(&message).is_some() || shell_command(&message).is_some() {
            Vec::new()
        } else {
            let own = typed.as_deref().unwrap_or(&message);
            full_path(&message).map_or_else(|| mentioned_pictures(own), |path| vec![path])
        };
        self.submit_typed(message, typed, fx);
        ask_host(pictures, fx);
    }

    /// The host has looked at the paths.
    pub(super) fn pictures_found(&mut self, found: bool, fx: &mut Vec<AppEffect>) {
        if found {
            self.note(text::PICTURE_NOT_ACCEPTED, self.theme.warning(), fx);
        }
    }
}

fn ask_host(pictures: Vec<String>, fx: &mut Vec<AppEffect>) {
    if !pictures.is_empty() {
        fx.push(AppEffect::Host(HostRequest::Pictures(pictures)));
    }
}

fn is_picture(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(name, extension)| {
        !name.is_empty() && EXTENSIONS.iter().any(|e| extension.eq_ignore_ascii_case(e))
    })
}

/// The full path of a picture that is the whole `text`, as terminals type a dropped file: bare, in
/// quotes or as a `file://` address.
fn full_path(text: &str) -> Option<String> {
    let path = text.trim().trim_matches(['"', '\'']);
    let drive = path.as_bytes().get(1..3);
    let full = path.starts_with(['/', '~'])
        || path.starts_with("file://")
        || path.starts_with(r"\\")
        || drive.is_some_and(|d| d == br":\" || d == b":/");
    (full && !path.contains('\n') && is_picture(path)).then(|| path.to_owned())
}

/// The pictures of `@path` and `@"path with spaces"` in a message.
fn mentioned_pictures(message: &str) -> Vec<String> {
    let word_start = |at: usize| {
        let before = message[..at].chars().next_back();
        before.is_none_or(char::is_whitespace)
    };
    message
        .match_indices('@')
        .filter(|&(at, _)| word_start(at))
        .map(|(at, _)| mentioned(&message[at + 1..]))
        .filter(|path| is_picture(path))
        .take(MAX_ASKED)
        .map(str::to_owned)
        .collect()
}

/// The path at the start of `rest`, the text after an `@`.
fn mentioned(rest: &str) -> &str {
    match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or_default(),
        None => {
            let word = rest.split(char::is_whitespace).next().unwrap_or_default();
            word.trim_end_matches(['.', ',', ';', ':', '!', '?', ')'])
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use naparnik_core::config::PermissionMode;
    use naparnik_core::protocol::Op;

    use super::*;
    use crate::app::{AppInput, AppOptions};
    use crate::host::HostReply;

    fn app() -> App {
        App::new(AppOptions {
            width: 100,
            height: 20,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        })
    }

    /// The paths the host is asked about.
    fn asked(fx: &[AppEffect]) -> Vec<&str> {
        fx.iter()
            .filter_map(|effect| match effect {
                AppEffect::Host(HostRequest::Pictures(paths)) => Some(paths),
                _ => None,
            })
            .flatten()
            .map(String::as_str)
            .collect()
    }

    fn paste(app: &mut App, pasted: &str) -> Vec<AppEffect> {
        app.handle(AppInput::Paste(pasted.into(), Instant::now()))
    }

    fn submit(app: &mut App, message: &str) -> Vec<AppEffect> {
        app.input.set_text(message);
        let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        app.handle(AppInput::Key(key, Instant::now()))
    }

    #[test]
    fn a_dropped_path_is_asked_about_and_stays() {
        for (pasted, path) in [
            ("/home/user/shot.PNG", "/home/user/shot.PNG"),
            ("'/home/user/my shot.jpg' ", "/home/user/my shot.jpg"),
            (r"C:\shots\a.bmp", r"C:\shots\a.bmp"),
            ("file:///home/user/a.webp", "file:///home/user/a.webp"),
        ] {
            let mut app = app();
            assert_eq!(asked(&paste(&mut app, pasted)), [path]);
            assert_eq!(app.input.text(), pasted);
        }
        for text in ["/home/user/a.rs", "see a.png", "a.png", "line\n/x/a.png"] {
            assert_eq!(paste(&mut app(), text), [], "{text}");
        }
    }

    #[test]
    fn the_note_comes_only_for_a_picture_that_is_there() {
        for (found, noted) in [(true, true), (false, false)] {
            let fx = app().handle(AppInput::Host(HostReply::Pictures(found)));
            assert_eq!(format!("{fx:?}").contains("не принимает"), noted);
        }
    }

    #[test]
    fn a_paste_without_text_is_answered() {
        let mut app = app();
        let fx = paste(&mut app, "");
        assert!(format!("{fx:?}").contains("нет текста"));
        assert!(app.input.is_empty());
    }

    #[test]
    fn the_pictures_of_a_message_are_asked_about() {
        for (message, pictures) in [
            ("что здесь? @docs/shot.png", vec!["docs/shot.png"]),
            ("@\"my shots/a.jpeg\" что это", vec!["my shots/a.jpeg"]),
            ("сравни @a.gif, и @b.png", vec!["a.gif", "b.png"]),
            // A file dropped on the window on Windows.
            (r"C:\my shots\a.png", vec![r"C:\my shots\a.png"]),
            ("поправь @src/main.rs", vec![]),
            ("вставь a.png в README", vec![]),
            ("mail@a.png", vec![]),
        ] {
            let fx = submit(&mut app(), message);
            let sent = AppEffect::SendOp(Op::UserInput {
                text: message.into(),
            });
            assert!(fx.contains(&sent), "{fx:?}");
            assert_eq!(asked(&fx), pictures, "{message}");
        }
    }

    #[test]
    fn a_command_is_not_asked_about() {
        for command in ["/rename Обзор @logo.png", "/find @logo.png", "!ls @a.png"] {
            let fx = submit(&mut app(), command);
            assert!(asked(&fx).is_empty(), "{command}");
        }
    }
}
